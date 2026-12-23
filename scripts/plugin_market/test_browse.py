"""Synthetic offline catalog browse, cancel and unavailable branches."""

from hashlib import sha256
import json
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
TOOL = Path(__file__).with_name("browse.py")
CATALOG = Path(__file__).with_name("private_catalog.py")
AUTHOR = ROOT / "tools/engine-package/author.py"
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

    def author_pec(self, raw):
        proc = subprocess.run([sys.executable, "-IBS", str(AUTHOR), "pec"],
                              input=raw, capture_output=True, timeout=10)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        return proc.stdout

    def browse(self, *args, data=b"", store=None, profile=None, engine=None, params=None):
        command = [sys.executable, "-IBS", str(TOOL),
                   str(self.store if store is None else store),
                   str(self.profile if profile is None else profile),
                   str(self.engine if engine is None else engine),
                   json.dumps(self.params if params is None else params), *args]
        return subprocess.run(command, input=data, capture_output=True, timeout=10)

    def browse_pec_only(self, data=b"", store=None):
        command = [sys.executable, "-IBS", str(TOOL),
                   str(self.store if store is None else store), "--pec"]
        return subprocess.run(command, input=data, capture_output=True, timeout=10)

    def browse_compare_only(self, *options, data=b"", store=None):
        command = [sys.executable, "-IBS", str(TOOL),
                   str(self.store if store is None else store), *options]
        return subprocess.run(command, input=data, capture_output=True, timeout=10)

    def start_browse(self, *options):
        if not options:
            options = ("--json",)
        return subprocess.Popen(
            [sys.executable, "-IBS", str(TOOL), str(self.store), str(self.profile),
             str(self.engine), json.dumps(self.params), *options],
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

    def test_browse_query_filters_snapshot_numbering_and_rechecks_changes(self):
        other = json.loads(RAW)
        other["id"] = "other-demo"
        other["name"] = "Other Demo"
        other["engine"] = dict(other["engine"], engine_id="other-demo")
        other_raw = browser.author.encode(other)
        other_digest = sha256(other_raw).hexdigest()
        newer = RAW.replace(b"1.0.0", b"2.0.0")
        newer_digest = sha256(newer).hexdigest()
        basalt = json.loads(RAW)
        basalt["id"] = "basalt-demo"
        basalt["name"] = "Basalt Demo"
        basalt["engine"] = dict(basalt["engine"], engine_id="basalt-demo",
                                executable="bin/basalt", formats=["basalt_pack"])
        basalt_raw = browser.author.encode(basalt)
        basalt_digest = sha256(basalt_raw).hexdigest()
        strata = json.loads(RAW)
        strata["id"] = "strata-demo"
        strata["name"] = "Strata Demo"
        strata["engine"] = dict(strata["engine"], engine_id="strata-demo",
                                executable="bin/strata", formats=["strata_pack"])
        strata_raw = browser.author.encode(strata)
        strata_digest = sha256(strata_raw).hexdigest()
        empty_pkg = json.loads(RAW)
        empty_pkg["id"] = "empty-demo"
        empty_pkg["name"] = "Empty Demo"
        empty_pkg["engine"] = dict(empty_pkg["engine"], engine_id="empty-demo",
                                   executable="bin/empty", formats=[])
        empty_raw = browser.author.encode(empty_pkg)
        empty_digest = sha256(empty_raw).hexdigest()
        self.catalog("submit", "alice", other_digest, data=other_raw)
        self.catalog("submit", "alice", newer_digest, data=newer)
        self.catalog("submit", "alice", basalt_digest, data=basalt_raw)
        self.catalog("submit", "alice", strata_digest, data=strata_raw)
        self.catalog("submit", "alice", empty_digest, data=empty_raw)
        before = self.snapshot()

        by_name = self.browse("--json", "--query", "firefly", data=b"2\n")
        self.assertEqual(by_name.returncode, 0, by_name.stderr)
        view = json.loads(by_name.stdout)
        self.assertEqual(view["selection"]["share"], "alice/firefly-demo@2.0.0")
        self.assertEqual(view["version"], "2.0.0")
        self.assertEqual(view["preview"]["package"]["sha256"], newer_digest)
        self.assertIn(b"1. alice/firefly-demo@1.0.0", by_name.stderr)
        self.assertIn(b"2. alice/firefly-demo@2.0.0", by_name.stderr)
        self.assertNotIn(b"other-demo", by_name.stderr)
        self.assertIn(b"filter: 'firefly'", by_name.stderr)
        by_other = self.browse("--json", "--query=other", data=b"1\n")
        self.assertEqual(by_other.returncode, 0, by_other.stderr)
        other_view = json.loads(by_other.stdout)
        self.assertEqual(other_view["selection"]["share"], "alice/other-demo@1.0.0")
        self.assertEqual(other_view["version"], "1.0.0")
        self.assertEqual(other_view["preview"]["package"]["sha256"], other_digest)
        self.assertIn(b"1. alice/other-demo@1.0.0", by_other.stderr)
        self.assertNotIn(b"firefly-demo", by_other.stderr)
        self.assertIn(b"filter: 'other'", by_other.stderr)

        pec = self.browse("--pec", "--query", "other", data=b"1\n")
        self.assertEqual(pec.returncode, 0, pec.stderr)
        self.assertEqual(pec.stdout, self.author_pec(other_raw))
        self.assertEqual(set(json.loads(pec.stdout)),
                         {"schema", "contract", "engine_id", "executable", "args", "formats"})
        self.assertNotIn(str(self.root).encode(), pec.stdout)
        self.assertFalse(pec.stdout.endswith(b"\n"))
        empty = self.browse("--json", "--query", "no-such-engine", data=b"\n")
        self.assertEqual(empty.returncode, 0, empty.stderr)
        self.assertEqual(json.loads(empty.stdout),
                         {"status": "cancelled", "binding_written": False})
        self.assertIn(b"(none)", empty.stderr)
        self.assertEqual(self.snapshot(), before)
        self.assertEqual(list(self.profile.iterdir()), [])

        by_gguf = self.browse("--json", "--format", "gguf", data=b"3" + bytes([10]))
        self.assertEqual(by_gguf.returncode, 0, by_gguf.stderr)
        self.assertIn(b"filter: declared format 'gguf'", by_gguf.stderr)
        self.assertIn(b"declaration only", by_gguf.stderr)
        self.assertIn(b"not rejected", by_gguf.stderr)
        self.assertIn(b"1. alice/firefly-demo@1.0.0", by_gguf.stderr)
        self.assertIn(b"2. alice/other-demo@1.0.0", by_gguf.stderr)
        self.assertIn(b"3. alice/firefly-demo@2.0.0", by_gguf.stderr)
        self.assertNotIn(b"basalt-demo", by_gguf.stderr)
        self.assertNotIn(b"strata-demo", by_gguf.stderr)
        self.assertNotIn(b"empty-demo", by_gguf.stderr)
        gguf_view = json.loads(by_gguf.stdout)
        self.assertEqual(gguf_view["selection"]["share"], "alice/firefly-demo@2.0.0")
        self.assertEqual(gguf_view["preview"]["package"]["sha256"], newer_digest)
        by_strata = self.browse("--json", "--format=strata_pack", data=b"4" + bytes([10]))
        self.assertEqual(by_strata.returncode, 0, by_strata.stderr)
        self.assertIn(b"filter: declared format 'strata_pack'", by_strata.stderr)
        self.assertIn(b"4. alice/strata-demo@1.0.0", by_strata.stderr)
        strata_view = json.loads(by_strata.stdout)
        self.assertEqual(strata_view["selection"]["share"], "alice/strata-demo@1.0.0")
        self.assertEqual(strata_view["preview"]["package"]["sha256"], strata_digest)
        self.assertFalse(strata_view["preview"]["preview"]["declared"])
        self.assertEqual(strata_view["preview"]["preview"]["support"], "unknown")
        self.assertFalse(strata_view["preview"]["package"]["verified"])
        combined = self.browse("--json", "--query", "demo", "--format", "basalt_pack",
                               data=b"1" + bytes([10]))
        self.assertEqual(combined.returncode, 0, combined.stderr)
        self.assertIn(b"filter: 'demo'", combined.stderr)
        self.assertIn(b"filter: declared format 'basalt_pack'", combined.stderr)
        self.assertIn(b"1. alice/basalt-demo@1.0.0", combined.stderr)
        self.assertNotIn(b"firefly-demo", combined.stderr)
        combined_view = json.loads(combined.stdout)
        self.assertEqual(combined_view["selection"]["share"], "alice/basalt-demo@1.0.0")
        self.assertEqual(combined_view["preview"]["package"]["sha256"], basalt_digest)
        self.assertTrue(combined_view["preview"]["preview"]["declared"])
        self.assertEqual(combined_view["preview"]["preview"]["support"], "unknown")
        self.assertFalse(combined_view["preview"]["package"]["verified"])
        for options in (("--format", "strata_pack", "--query", "basalt"),
                        ("--format", "unknown-format")):
            with self.subTest(no_match=options):
                nomatch = self.browse("--json", *options, data=bytes([10]))
                self.assertEqual(nomatch.returncode, 0, nomatch.stderr)
                self.assertEqual(json.loads(nomatch.stdout),
                                 {"status": "cancelled", "binding_written": False})
                self.assertIn(b"(none)", nomatch.stderr)
                self.assertEqual(self.snapshot(), before)
                self.assertEqual(list(self.profile.iterdir()), [])
        pec_format = self.browse("--pec", "--format", "strata_pack", "--query", "strata",
                                 data=("alice/strata-demo@1.0.0" + chr(10)).encode())
        self.assertEqual(pec_format.returncode, 0, pec_format.stderr)
        self.assertEqual(pec_format.stdout, self.author_pec(strata_raw))
        self.assertEqual(set(json.loads(pec_format.stdout)),
                         {"schema", "contract", "engine_id", "executable", "args", "formats"})
        self.assertNotIn(str(self.root).encode(), pec_format.stdout)
        self.assertFalse(pec_format.stdout.endswith(bytes([10])))
        default_unknown = self.browse("--json", data=b"6" + bytes([10]))
        self.assertEqual(default_unknown.returncode, 0, default_unknown.stderr)
        unknown_view = json.loads(default_unknown.stdout)
        self.assertEqual(unknown_view["selection"]["share"], "alice/empty-demo@1.0.0")
        self.assertEqual(unknown_view["preview"]["package"]["sha256"], empty_digest)
        self.assertFalse(unknown_view["preview"]["preview"]["declared"])
        self.assertEqual(unknown_view["preview"]["preview"]["support"], "unknown")
        self.assertFalse(unknown_view["preview"]["package"]["verified"])
        self.assertEqual(self.snapshot(), before)
        self.assertEqual(list(self.profile.iterdir()), [])

        page1 = self.browse("--json", "--page-size", "2", "--page", "1",
                            data=b"2" + bytes([10]))
        self.assertEqual(page1.returncode, 0, page1.stderr)
        self.assertIn(b"page: 1/3 (packages 1-2 of 6)", page1.stderr)
        self.assertIn(b"1. alice/firefly-demo@1.0.0", page1.stderr)
        self.assertIn(b"2. alice/other-demo@1.0.0", page1.stderr)
        self.assertNotIn(b"3. alice/firefly-demo@2.0.0", page1.stderr)
        self.assertEqual(json.loads(page1.stdout)["selection"]["share"],
                         "alice/other-demo@1.0.0")
        page2 = self.browse("--json", "--page-size", "2", "--page", "2",
                            data=b"4" + bytes([10]))
        self.assertEqual(page2.returncode, 0, page2.stderr)
        self.assertIn(b"page: 2/3 (packages 3-4 of 6)", page2.stderr)
        self.assertIn(b"3. alice/firefly-demo@2.0.0", page2.stderr)
        self.assertIn(b"4. alice/basalt-demo@1.0.0", page2.stderr)
        self.assertEqual(json.loads(page2.stdout)["selection"]["share"],
                         "alice/basalt-demo@1.0.0")
        last_page = self.browse("--json", "--page-size=2", "--page=3",
                                data=b"5" + bytes([10]))
        self.assertEqual(last_page.returncode, 0, last_page.stderr)
        self.assertIn(b"page: 3/3 (packages 5-6 of 6)", last_page.stderr)
        self.assertIn(b"5. alice/strata-demo@1.0.0", last_page.stderr)
        self.assertIn(b"6. alice/empty-demo@1.0.0", last_page.stderr)
        self.assertEqual(json.loads(last_page.stdout)["selection"]["share"],
                         "alice/strata-demo@1.0.0")
        for options, expected_text in ((
                ("--page-size", "2", "--page", "4"), b"page 4 is outside 1-3"),
                (("--page-size", "0", "--page", "1"),
                 b"page size must be a positive integer"),
                (("--page", "2"), b"--page requires --page-size")):
            with self.subTest(pagination_error=options):
                failed_page = self.browse("--json", *options, data=b"1" + bytes([10]))
                self.assertEqual(failed_page.returncode, 1)
                self.assertEqual(failed_page.stdout, b"")
                self.assertIn(expected_text, failed_page.stderr)
                self.assertEqual(self.snapshot(), before)
                self.assertEqual(list(self.profile.iterdir()), [])
        wrong_number = self.browse("--json", "--page-size", "2", "--page", "1",
                                   data=b"3" + bytes([10]))
        self.assertEqual(wrong_number.returncode, 1)
        self.assertEqual(wrong_number.stdout, b"")
        self.assertIn(b"package number is not in the available list", wrong_number.stderr)
        wrong_share = self.browse("--json", "--page-size", "2", "--page", "1",
                                  data=b"alice/basalt-demo@1.0.0" + bytes([10]))
        self.assertEqual(wrong_share.returncode, 1)
        self.assertEqual(wrong_share.stdout, b"")
        self.assertIn(b"package is unknown or unavailable", wrong_share.stderr)
        filtered_page = self.browse("--json", "--query", "alice", "--format", "gguf",
                                    "--page-size", "2", "--page", "2",
                                    data=b"3" + bytes([10]))
        self.assertEqual(filtered_page.returncode, 0, filtered_page.stderr)
        self.assertIn(b"filter: 'alice'", filtered_page.stderr)
        self.assertIn(b"filter: declared format 'gguf'", filtered_page.stderr)
        self.assertIn(b"page: 2/2 (packages 3-3 of 3)", filtered_page.stderr)
        filtered_view = json.loads(filtered_page.stdout)
        self.assertEqual(filtered_view["selection"]["share"],
                         "alice/firefly-demo@2.0.0")
        self.assertEqual(filtered_view["preview"]["package"]["sha256"], newer_digest)
        pec_page = self.browse("--pec", "--format", "gguf", "--page-size", "2",
                               "--page", "2", data=b"3" + bytes([10]))
        self.assertEqual(pec_page.returncode, 0, pec_page.stderr)
        self.assertEqual(pec_page.stdout, self.author_pec(newer))
        self.assertEqual(set(json.loads(pec_page.stdout)),
                         {"schema", "contract", "engine_id", "executable", "args", "formats"})
        self.assertNotIn(str(self.root).encode(), pec_page.stdout)
        self.assertFalse(pec_page.stdout.endswith(bytes([10])))
        compare_page = self.browse("--json", "--page-size", "2", "--page", "2",
                                   "--compare-old", SHARE,
                                   data=b"3" + bytes([10]))
        self.assertEqual(compare_page.returncode, 0, compare_page.stderr)
        compare_view = json.loads(compare_page.stdout)
        self.assertEqual(compare_view["status"], "compared")
        self.assertEqual(compare_view["change"], "different-version")
        self.assertEqual(compare_view["old"]["share"], SHARE)
        self.assertEqual(compare_view["new"]["version"], "2.0.0")
        self.assertEqual((compare_view["old"]["source"], compare_view["new"]["source"]),
                         ("catalog", "catalog"))
        self.assertNotIn("confirmation", compare_view)
        self.assertEqual(self.snapshot(), before)
        self.assertEqual(list(self.profile.iterdir()), [])

        proc = self.start_browse("--json", "--page-size", "2", "--page", "3")
        self.assertIn(b"Available packages:", proc.stderr.readline())
        self.catalog("withdraw", "alice", "alice/empty-demo@1.0.0")
        changed_page = self.snapshot()
        rc, stdout, stderr = self.finish_browse(proc, b"6" + bytes([10]))
        self.assertEqual(rc, 1)
        self.assertEqual(stdout, b"")
        self.assertIn(b"selection was withdrawn since it was listed; refresh and choose again",
                      stderr)
        self.assertEqual(self.snapshot(), changed_page)
        self.assertEqual(list(self.profile.iterdir()), [])

        proc = self.start_browse("--json", "--format", "strata_pack")
        self.assertIn(b"Available packages:", proc.stderr.readline())
        self.catalog("withdraw", "alice", "alice/strata-demo@1.0.0")
        changed_format = self.snapshot()
        rc, stdout, stderr = self.finish_browse(proc, b"4" + bytes([10]))
        self.assertEqual(rc, 1)
        self.assertEqual(stdout, b"")
        self.assertIn(b"selection was withdrawn since it was listed; refresh and choose again",
                      stderr)
        self.assertEqual(self.snapshot(), changed_format)
        self.assertEqual(list(self.profile.iterdir()), [])

        proc = self.start_browse("--json", "--query", "firefly")
        self.assertIn(b"Available packages:", proc.stderr.readline())
        self.catalog("withdraw", "alice", SHARE)
        changed = self.snapshot()
        rc, stdout, stderr = self.finish_browse(proc, b"1\n")
        self.assertEqual(rc, 1)
        self.assertEqual(stdout, b"")
        self.assertIn(b"selection was withdrawn since it was listed; refresh and choose again",
                      stderr)
        self.assertEqual(self.snapshot(), changed)
        self.assertEqual(list(self.profile.iterdir()), [])

        proc = self.start_browse("--json", "--query", "other")
        self.assertIn(b"Available packages:", proc.stderr.readline())
        self.catalog("withdraw", "alice", "alice/firefly-demo@2.0.0")
        changed = self.snapshot()
        rc, stdout, stderr = self.finish_browse(proc, b"1\n")
        self.assertEqual(rc, 0, stderr)
        preserved = json.loads(stdout)
        self.assertEqual(preserved["selection"]["share"], "alice/other-demo@1.0.0")
        self.assertEqual(preserved["preview"]["package"]["sha256"], other_digest)
        self.assertEqual(self.snapshot(), changed)
        self.assertEqual(list(self.profile.iterdir()), [])

    def test_browse_versions_search_distinguish_authors_versions_withdrawal_and_unverified(self):
        newer = RAW.replace(b"1.0.0", b"2.0.0")
        newer_sha = sha256(newer).hexdigest()
        self.catalog("submit", "alice", newer_sha, data=newer)
        withdrawn = RAW.replace(b"1.0.0", b"3.0.0")
        self.catalog("submit", "alice", sha256(withdrawn).hexdigest(), data=withdrawn)
        self.catalog("withdraw", "alice", "alice/firefly-demo@3.0.0")
        bob = json.loads(RAW)
        bob["id"] = "bob-firefly"
        bob["name"] = "Firefly Demo"
        bob["engine"] = dict(bob["engine"], engine_id="bob-firefly")
        bob_raw = browser.author.encode(bob)
        bob_sha = sha256(bob_raw).hexdigest()
        self.catalog("submit", "bob", bob_sha, data=bob_raw)
        extra = json.loads(RAW)
        extra["id"] = "firefly-extra"
        extra["name"] = "Firefly Demo"
        extra["engine"] = dict(extra["engine"], engine_id="firefly-extra")
        extra_raw = browser.author.encode(extra)
        extra_sha = sha256(extra_raw).hexdigest()
        self.catalog("submit", "alice", extra_sha, data=extra_raw)
        before = self.snapshot()

        def nested_strings(value):
            if isinstance(value, str):
                yield value
            elif isinstance(value, dict):
                for key, item in value.items():
                    yield from nested_strings(key)
                    yield from nested_strings(item)
            elif isinstance(value, list):
                for item in value:
                    yield from nested_strings(item)

        def assert_no_private_strings(data, forbidden):
            raw = data.decode("utf-8")
            parsed = json.loads(raw)
            strings = list(nested_strings(parsed))
            variants = set()
            for token in forbidden:
                variants.add(token)
                variants.add(token.replace("\\", "/"))
                variants.add(token.replace("/", "\\"))
                variants.add(json.dumps(token)[1:-1])
            for variant in variants:
                self.assertNotIn(variant, raw)
                normalized = variant.replace("\\", "/")
                for text in strings:
                    self.assertNotIn(variant, text)
                    self.assertNotIn(normalized, text.replace("\\", "/"))

        target_share = "alice/firefly-demo@2.0.0"
        probe = self.browse_compare_only("--json", "--versions",
                                         data=(target_share + "\n").encode())
        self.assertEqual(probe.returncode, 0, probe.stderr)
        self.assertEqual(json.loads(probe.stdout)["selection"]["share"], target_share)
        menu = []
        for line in probe.stderr.decode().splitlines():
            stripped = line.strip()
            if not stripped or not stripped[0].isdigit():
                continue
            match = re.fullmatch(r"(\d+)\. (\S+) - (.+) \(source: (\w+)\)", stripped)
            self.assertIsNotNone(match, line)
            menu.append((int(match.group(1)), match.group(2),
                         match.group(3), match.group(4)))
        expected_menu = {
            "alice/firefly-demo@1.0.0": "Firefly Demo",
            "alice/firefly-demo@2.0.0": "Firefly Demo",
            "bob/bob-firefly@1.0.0": "Firefly Demo",
            "alice/firefly-extra@1.0.0": "Firefly Demo",
        }
        self.assertEqual(len(menu), len(expected_menu))
        self.assertEqual(len({number for number, *_ in menu}), len(menu))
        self.assertEqual(len({share for _, share, *_ in menu}), len(menu))
        self.assertEqual({share for _, share, *_ in menu}, set(expected_menu))
        self.assertEqual({number for number, *_ in menu}, set(range(1, len(menu) + 1)))
        for number, share, name, source in menu:
            self.assertEqual((name, source), (expected_menu[share], "catalog"))
        target_numbers = [number for number, share, *_ in menu if share == target_share]
        self.assertEqual(len(target_numbers), 1)

        listed = self.browse_compare_only(
            "--json", "--versions", data=f"{target_numbers[0]}\n".encode())
        self.assertEqual(listed.returncode, 0, listed.stderr)
        view = json.loads(listed.stdout)
        self.assertEqual(set(view), {"status", "selection", "versions", "binding_written"})
        self.assertEqual(view["selection"], {
            "share": target_share, "author": "alice",
            "id": "firefly-demo", "name": "Firefly Demo", "version": "2.0.0"})
        self.assertFalse(view["binding_written"])
        expected_versions = {
            "alice/firefly-demo@1.0.0": {
                "share": "alice/firefly-demo@1.0.0", "source": "catalog",
                "author": "alice", "id": "firefly-demo", "name": "Firefly Demo",
                "version": "1.0.0", "sha256": SHA, "digest_checked": True,
                "verified": False, "withdrawn": False},
            "alice/firefly-demo@2.0.0": {
                "share": "alice/firefly-demo@2.0.0", "source": "catalog",
                "author": "alice", "id": "firefly-demo", "name": "Firefly Demo",
                "version": "2.0.0", "sha256": newer_sha, "digest_checked": True,
                "verified": False, "withdrawn": False},
        }
        versions = view["versions"]
        self.assertEqual(len(versions), len(expected_versions))
        self.assertEqual(len({item["share"] for item in versions}), len(versions))
        self.assertEqual({item["share"] for item in versions}, set(expected_versions))
        for share, wanted in expected_versions.items():
            matches = [item for item in versions if item["share"] == share]
            self.assertEqual(len(matches), 1)
            self.assertEqual(matches[0], wanted)
        assert_no_private_strings(listed.stdout, (
            "bob-firefly", "firefly-extra", "3.0.0", "confirmation",
            str(self.root), str(self.profile), str(self.engine), SECRET.decode(),
        ))

        search = self.catalog("search", "firefly")
        expected_search = {
            "alice/firefly-demo@1.0.0": ("alice", "firefly-demo", "Firefly Demo", "1.0.0", SHA),
            "alice/firefly-demo@2.0.0": ("alice", "firefly-demo", "Firefly Demo", "2.0.0", newer_sha),
            "bob/bob-firefly@1.0.0": ("bob", "bob-firefly", "Firefly Demo", "1.0.0", bob_sha),
            "alice/firefly-extra@1.0.0": ("alice", "firefly-extra", "Firefly Demo", "1.0.0", extra_sha),
        }
        self.assertEqual(len(search), len(expected_search))
        self.assertEqual(len({item["share"] for item in search}), len(search))
        self.assertEqual({item["share"] for item in search}, set(expected_search))
        for share, fields in expected_search.items():
            matches = [item for item in search if item["share"] == share]
            self.assertEqual(len(matches), 1)
            item = matches[0]
            self.assertEqual((item["author"], item["id"], item["name"],
                              item["version"], item["sha256"]), fields)
            self.assertEqual((item["source"], item["digest_checked"], item["verified"],
                              "withdrawn" in item),
                             ("catalog", True, False, False))

        compared = self.browse_compare_only(
            "--json", "--compare-old", "alice/firefly-demo@3.0.0",
            data=f"{target_numbers[0]}\n".encode())
        self.assertEqual(compared.returncode, 0, compared.stderr)
        compared_view = json.loads(compared.stdout)
        self.assertEqual((compared_view["old"]["share"],
                          compared_view["old"]["version"],
                          compared_view["old"]["withdrawn"]),
                         ("alice/firefly-demo@3.0.0", "3.0.0", True))
        self.assertEqual((compared_view["new"]["share"],
                          compared_view["new"]["version"],
                          compared_view["new"]["withdrawn"]),
                         ("alice/firefly-demo@2.0.0", "2.0.0", False))
        self.assertEqual((compared_view["old"]["source"],
                          compared_view["old"]["verified"],
                          compared_view["new"]["source"],
                          compared_view["new"]["verified"]),
                         ("catalog", False, "catalog", False))
        self.assertNotIn("confirmation", compared_view)
        assert_no_private_strings(compared.stdout, (
            "bob-firefly", "firefly-extra", "confirmation",
            str(self.root), str(self.profile), str(self.engine), SECRET.decode(),
        ))
        self.assertEqual(self.snapshot(), before)
        self.assertEqual(list(self.profile.iterdir()), [])

    def test_browse_compare_old_selected_version_is_read_only(self):
        package = json.loads(RAW)
        package["version"] = "2.0.0"
        package["engine"] = dict(package["engine"], executable="bin/firefly-v2",
                                 formats=["gguf"])
        raw2 = browser.author.encode(package)
        digest2 = sha256(raw2).hexdigest()
        self.catalog("submit", "alice", digest2, data=raw2)
        before = self.snapshot()

        same = self.browse("--json", "--compare-old", SHARE, data=b"1\n")
        self.assertEqual(same.returncode, 0, same.stderr)
        same_view = json.loads(same.stdout)
        self.assertEqual(same_view["status"], "compared")
        self.assertEqual(same_view["change"], "same-package")
        self.assertEqual(same_view["declarations"]["changed"], {})
        self.assertEqual((same_view["old"]["version"], same_view["new"]["version"]),
                         ("1.0.0", "1.0.0"))
        self.assertNotIn("confirmation", same_view)

        compared = self.browse("--json", "--compare-old", SHARE, "--query", "firefly",
                               data=b"2\n")
        self.assertEqual(compared.returncode, 0, compared.stderr)
        view = json.loads(compared.stdout)
        self.assertEqual(view["status"], "compared")
        self.assertEqual(view["change"], "different-version")
        self.assertEqual(view["old"]["share"], SHARE)
        self.assertEqual(view["old"]["source"], "catalog")
        self.assertEqual(view["old"]["version"], "1.0.0")
        self.assertFalse(view["old"]["withdrawn"])
        self.assertEqual(view["new"]["share"], "alice/firefly-demo@2.0.0")
        self.assertEqual(view["new"]["source"], "catalog")
        self.assertEqual(view["new"]["version"], "2.0.0")
        self.assertEqual(view["new"]["sha256"], digest2)
        self.assertFalse(view["new"]["withdrawn"])
        self.assertEqual(view["declarations"]["old"], json.loads(RAW)["engine"])
        self.assertEqual(view["declarations"]["new"], package["engine"])
        self.assertEqual(view["declarations"]["changed"], {
            "executable": {"old": "bin/firefly", "new": "bin/firefly-v2"},
            "formats": {"old": ["gguf", "strata_pack"], "new": ["gguf"]},
        })
        self.assertFalse(view["author_authenticated"])
        self.assertFalse(view["binding_written"])
        self.assertNotIn("confirmation", view)
        self.assertNotIn(str(self.root).encode(), compared.stdout)
        self.assertNotIn(str(self.profile).encode(), compared.stdout)
        self.assertNotIn(str(self.engine).encode(), compared.stdout)
        self.assertNotIn(SECRET, compared.stdout)
        self.assertEqual(list(self.profile.iterdir()), [])
        self.assertEqual(self.snapshot(), before)

        only = self.browse_compare_only("--json", "--compare-old", SHARE,
                                        data=b"alice/firefly-demo@2.0.0\n")
        self.assertEqual(only.returncode, 0, only.stderr)
        self.assertEqual(json.loads(only.stdout), view)
        self.assertEqual(self.snapshot(), before)

        text = self.browse("--compare-old", SHARE, data=b"2\n")
        self.assertEqual(text.returncode, 0, text.stderr)
        output = text.stdout.decode()
        for label in ("Comparison: different-version", "Old: alice/firefly-demo@1.0.0",
                      "source: catalog", "version: 1.0.0",
                      "New: alice/firefly-demo@2.0.0", "Declarations:",
                      "executable:", "bin/firefly-v2"):
            self.assertIn(label, output)
        self.assertNotIn(str(self.root), output)
        self.assertNotIn(str(self.profile), output)
        self.assertNotIn(SECRET.decode(), output)
        self.assertNotIn("confirmation", output)
        self.assertNotIn("Format declarations", output)
        self.assertNotIn("format_diff", view)
        self.assertEqual(self.snapshot(), before)
        self.assertEqual(list(self.profile.iterdir()), [])

        # Optional explicit format declaration diff; default text/JSON stay unchanged.
        diffed = self.browse_compare_only(
            "--json", "--compare-old", SHARE, "--format-diff",
            data=b"alice/firefly-demo@2.0.0\n")
        self.assertEqual(diffed.returncode, 0, diffed.stderr)
        diffed_view = json.loads(diffed.stdout)
        for key, value in view.items():
            self.assertEqual(diffed_view[key], value)
        self.assertEqual(diffed_view["format_diff"], {
            "direction": "old->new",
            "old_share": SHARE,
            "new_share": "alice/firefly-demo@2.0.0",
            "old_formats": ["gguf", "strata_pack"],
            "new_formats": ["gguf"],
            "added": [],
            "removed": ["strata_pack"],
            "changed": True,
            "old_unknown": False,
            "new_unknown": False,
            "declaration_only": True,
            "runtime_tested": False,
            "unlisted_unknown": True,
        })
        self.assertNotIn(str(self.root).encode(), diffed.stdout)
        self.assertNotIn(SECRET, diffed.stdout)
        self.assertEqual(self.snapshot(), before)
        self.assertEqual(list(self.profile.iterdir()), [])

        reverse = self.browse_compare_only(
            "--json", "--compare-old", "alice/firefly-demo@2.0.0", "--format-diff",
            data=b"1\n")
        self.assertEqual(reverse.returncode, 0, reverse.stderr)
        reverse_view = json.loads(reverse.stdout)
        self.assertEqual((reverse_view["old"]["share"], reverse_view["new"]["share"]),
                         ("alice/firefly-demo@2.0.0", SHARE))
        self.assertEqual(reverse_view["format_diff"], {
            "direction": "old->new",
            "old_share": "alice/firefly-demo@2.0.0",
            "new_share": SHARE,
            "old_formats": ["gguf"],
            "new_formats": ["gguf", "strata_pack"],
            "added": ["strata_pack"],
            "removed": [],
            "changed": True,
            "old_unknown": False,
            "new_unknown": False,
            "declaration_only": True,
            "runtime_tested": False,
            "unlisted_unknown": True,
        })
        self.assertEqual(self.snapshot(), before)

        unchanged = self.browse_compare_only(
            "--json", "--compare-old", SHARE, "--format-diff", data=b"1\n")
        self.assertEqual(unchanged.returncode, 0, unchanged.stderr)
        unchanged_view = json.loads(unchanged.stdout)
        self.assertEqual(unchanged_view["change"], "same-package")
        unchanged_diff = unchanged_view["format_diff"]
        self.assertEqual((unchanged_diff["old_share"], unchanged_diff["new_share"]),
                         (SHARE, SHARE))
        self.assertEqual(unchanged_diff["old_formats"], ["gguf", "strata_pack"])
        self.assertEqual(unchanged_diff["new_formats"], ["gguf", "strata_pack"])
        self.assertEqual((unchanged_diff["added"], unchanged_diff["removed"]), ([], []))
        self.assertFalse(unchanged_diff["changed"])
        self.assertFalse(unchanged_diff["old_unknown"])
        self.assertFalse(unchanged_diff["new_unknown"])
        self.assertEqual(self.snapshot(), before)

        text_diff = self.browse_compare_only(
            "--compare-old", SHARE, "--format-diff",
            data=b"alice/firefly-demo@2.0.0\n")
        self.assertEqual(text_diff.returncode, 0, text_diff.stderr)
        text_diff_out = text_diff.stdout.decode()
        for label in (
                "Format declarations (old -> new; declaration only, not runtime-tested):",
                f"  old ({SHARE}): ['gguf', 'strata_pack'] "
                "(empty declaration unknown: no)",
                "  new (alice/firefly-demo@2.0.0): ['gguf'] "
                "(empty declaration unknown: no)",
                "  added: []",
                "  removed: ['strata_pack']",
                "  changed: yes",
                "unlisted or empty declarations remain unknown",
                "declarations do not prove runtime support"):
            self.assertIn(label, text_diff_out)
        self.assertNotIn(str(self.root), text_diff_out)
        self.assertNotIn(SECRET.decode(), text_diff_out)
        self.assertNotIn("confirmation", text_diff_out)
        self.assertEqual(self.snapshot(), before)

        requires = self.browse_compare_only("--json", "--format-diff", data=b"1\n")
        self.assertEqual(requires.returncode, 1)
        self.assertEqual(requires.stdout, b"")
        self.assertIn(b"--format-diff requires --compare-old", requires.stderr)
        cancel_diff = self.browse_compare_only(
            "--json", "--compare-old", SHARE, "--format-diff", data=b"\n")
        self.assertEqual(cancel_diff.returncode, 0, cancel_diff.stderr)
        self.assertEqual(json.loads(cancel_diff.stdout),
                         {"status": "cancelled", "binding_written": False})
        self.assertEqual(self.snapshot(), before)
        self.assertEqual(list(self.profile.iterdir()), [])

        # Optional read-only version list for the selected same-author/same-id entry.
        withdrawn = RAW.replace(b"1.0.0", b"3.0.0")
        self.catalog("submit", "alice", sha256(withdrawn).hexdigest(), data=withdrawn)
        self.catalog("withdraw", "alice", "alice/firefly-demo@3.0.0")
        bob = json.loads(RAW)
        bob["id"] = "bob-firefly"
        bob["name"] = "Firefly Demo"
        bob["engine"] = dict(bob["engine"], engine_id="bob-firefly")
        bob_raw = browser.author.encode(bob)
        self.catalog("submit", "bob", sha256(bob_raw).hexdigest(), data=bob_raw)
        extra = json.loads(RAW)
        extra["id"] = "firefly-extra"
        extra["name"] = "Firefly Demo"
        extra["engine"] = dict(extra["engine"], engine_id="firefly-extra")
        extra_raw = browser.author.encode(extra)
        self.catalog("submit", "alice", sha256(extra_raw).hexdigest(), data=extra_raw)
        versions_before = self.snapshot()

        bob_listed = self.browse_compare_only(
            "--json", "--versions", "--query", "firefly", "--page-size", "1",
            "--page", "3", data=b"3\n")
        self.assertEqual(bob_listed.returncode, 0, bob_listed.stderr)
        bob_view = json.loads(bob_listed.stdout)
        self.assertEqual(bob_view["selection"]["share"], "bob/bob-firefly@1.0.0")
        self.assertEqual([item["share"] for item in bob_view["versions"]],
                         ["bob/bob-firefly@1.0.0"])
        self.assertEqual([item["version"] for item in bob_view["versions"]], ["1.0.0"])
        self.assertNotIn(b"alice/", bob_listed.stdout)
        self.assertEqual(self.snapshot(), versions_before)

        alice_listed = self.browse_compare_only("--json", "--versions", data=b"2\n")
        self.assertEqual(alice_listed.returncode, 0, alice_listed.stderr)
        alice_view = json.loads(alice_listed.stdout)
        self.assertEqual(set(alice_view),
                         {"status", "selection", "versions", "binding_written"})
        self.assertEqual(alice_view["status"], "versions")
        self.assertEqual(alice_view["selection"], {
            "share": "alice/firefly-demo@2.0.0", "author": "alice",
            "id": "firefly-demo", "name": "Firefly Demo", "version": "2.0.0"})
        self.assertEqual([item["share"] for item in alice_view["versions"]],
                         ["alice/firefly-demo@1.0.0", "alice/firefly-demo@2.0.0"])
        self.assertEqual([item["version"] for item in alice_view["versions"]],
                         ["1.0.0", "2.0.0"])
        for item in alice_view["versions"]:
            self.assertEqual((item["author"], item["id"], item["name"],
                              item["withdrawn"]),
                             ("alice", "firefly-demo", "Firefly Demo", False))
        self.assertFalse(alice_view["binding_written"])
        for absent in ("bob-firefly", "firefly-extra", "3.0.0", "confirmation",
                       str(self.root), str(self.profile), SECRET.decode()):
            self.assertNotIn(absent, alice_listed.stdout.decode())
        self.assertEqual(self.snapshot(), versions_before)
        self.assertEqual(list(self.profile.iterdir()), [])

        plain = self.browse_compare_only("--versions", data=b"2\n")
        self.assertEqual(plain.returncode, 0, plain.stderr)
        plain_out = plain.stdout.decode()
        plain_listing = plain_out.split(
            "Select a package number or share (blank line cancels): ", 1)[1]
        for label in ("Selected: alice/firefly-demo@2.0.0 (Firefly Demo)",
                      "Active versions with the same author and plugin id",
                      "version 1.0.0: alice/firefly-demo@1.0.0",
                      "version 2.0.0: alice/firefly-demo@2.0.0",
                      "Listing only:",
                      "no binding, comparison or consent token was written"):
            self.assertIn(label, plain_listing)
        for absent in ("bob-firefly", "firefly-extra", "3.0.0", "Old:", "New:",
                       "confirmation"):
            self.assertNotIn(absent, plain_listing)
        for absent in (str(self.root), SECRET.decode()):
            self.assertNotIn(absent, plain_out)
        self.assertEqual(self.snapshot(), versions_before)

        full = self.browse("--json", "--versions", data=b"2\n")
        self.assertEqual(full.returncode, 0, full.stderr)
        self.assertEqual(json.loads(full.stdout), alice_view)
        self.assertEqual(self.snapshot(), versions_before)
        self.assertEqual(list(self.profile.iterdir()), [])

        cancel_versions = self.browse_compare_only("--json", "--versions", data=b"\n")
        self.assertEqual(cancel_versions.returncode, 0, cancel_versions.stderr)
        self.assertEqual(json.loads(cancel_versions.stdout),
                         {"status": "cancelled", "binding_written": False})
        self.assertEqual(self.snapshot(), versions_before)
        self.assertEqual(list(self.profile.iterdir()), [])

        pec_conflict = self.browse_compare_only("--pec", "--versions", data=b"1\n")
        self.assertEqual(pec_conflict.returncode, 1)
        self.assertEqual(pec_conflict.stdout, b"")
        self.assertIn(b"choose --versions or --pec, not both", pec_conflict.stderr)
        compare_conflict = self.browse_compare_only(
            "--json", "--versions", "--compare-old", SHARE, data=b"2\n")
        self.assertEqual(compare_conflict.returncode, 1)
        self.assertEqual(compare_conflict.stdout, b"")
        self.assertIn(b"choose --versions or --compare-old, not both", compare_conflict.stderr)
        self.assertEqual(self.snapshot(), versions_before)

        proc = self.start_browse("--json", "--versions")
        self.assertIn(b"Available packages:", proc.stderr.readline())
        self.catalog("withdraw", "alice", SHARE)
        after_v1_withdraw = self.snapshot()
        rc, stdout, stderr = self.finish_browse(proc, b"2\n")
        self.assertEqual(rc, 0, stderr)
        after_withdraw_view = json.loads(stdout)
        self.assertEqual(after_withdraw_view["selection"]["share"],
                         "alice/firefly-demo@2.0.0")
        self.assertEqual([item["share"] for item in after_withdraw_view["versions"]],
                         ["alice/firefly-demo@2.0.0"])
        self.assertEqual(self.snapshot(), after_v1_withdraw)
        self.assertEqual(list(self.profile.iterdir()), [])

        proc = self.start_browse("--json", "--versions")
        self.assertIn(b"Available packages:", proc.stderr.readline())
        self.catalog("withdraw", "alice", "alice/firefly-demo@2.0.0")
        after_v2_withdraw = self.snapshot()
        rc, stdout, stderr = self.finish_browse(proc, b"1\n")
        self.assertEqual(rc, 1)
        self.assertEqual(stdout, b"")
        self.assertIn(b"selection was withdrawn since it was listed; refresh and choose again",
                      stderr)
        self.assertEqual(self.snapshot(), after_v2_withdraw)
        self.assertEqual(list(self.profile.iterdir()), [])

    def test_browse_compare_old_withdrawn_cross_package_and_unknown_policy(self):
        package = json.loads(RAW)
        package["version"] = "2.0.0"
        package["engine"] = dict(package["engine"], executable="bin/firefly-v2",
                                 formats=["gguf"])
        raw2 = browser.author.encode(package)
        digest2 = sha256(raw2).hexdigest()
        self.catalog("submit", "alice", digest2, data=raw2)
        other = json.loads(RAW)
        other["id"] = "other-demo"
        other["name"] = "Other Demo"
        other["engine"] = dict(other["engine"], engine_id="other-demo")
        other_raw = browser.author.encode(other)
        other_digest = sha256(other_raw).hexdigest()
        self.catalog("submit", "alice", other_digest, data=other_raw)
        before = self.snapshot()

        cross = self.browse("--json", "--compare-old", "alice/other-demo@1.0.0",
                            data=b"alice/firefly-demo@2.0.0\n")
        self.assertEqual(cross.returncode, 0, cross.stderr)
        cross_view = json.loads(cross.stdout)
        self.assertEqual(cross_view["change"], "different-id")
        self.assertEqual(cross_view["old"]["share"], "alice/other-demo@1.0.0")
        self.assertEqual(cross_view["old"]["source"], "catalog")
        self.assertEqual(cross_view["old"]["version"], "1.0.0")
        self.assertEqual(cross_view["new"]["version"], "2.0.0")
        self.assertEqual(cross_view["declarations"]["changed"], {
            "engine_id": {"old": "other-demo", "new": "firefly-demo"},
            "executable": {"old": "bin/firefly", "new": "bin/firefly-v2"},
            "formats": {"old": ["gguf", "strata_pack"], "new": ["gguf"]},
        })
        cross_diff = self.browse_compare_only(
            "--json", "--compare-old", "alice/other-demo@1.0.0", "--format-diff",
            data=b"alice/firefly-demo@2.0.0\n")
        self.assertEqual(cross_diff.returncode, 0, cross_diff.stderr)
        cross_diff_view = json.loads(cross_diff.stdout)
        cross_format = cross_diff_view["format_diff"]
        self.assertEqual((cross_format["old_share"], cross_format["new_share"]),
                         ("alice/other-demo@1.0.0", "alice/firefly-demo@2.0.0"))
        self.assertEqual(cross_format["old_formats"], ["gguf", "strata_pack"])
        self.assertEqual(cross_format["new_formats"], ["gguf"])
        self.assertEqual((cross_format["added"], cross_format["removed"]),
                         ([], ["strata_pack"]))
        self.assertTrue(cross_format["changed"])
        self.assertEqual(self.snapshot(), before)
        self.assertEqual(list(self.profile.iterdir()), [])

        self.catalog("withdraw", "alice", SHARE)
        after_withdraw = self.snapshot()
        withdrawn = self.browse("--json", "--compare-old", SHARE,
                                data=b"alice/firefly-demo@2.0.0\n")
        self.assertEqual(withdrawn.returncode, 0, withdrawn.stderr)
        withdrawn_view = json.loads(withdrawn.stdout)
        self.assertEqual(withdrawn_view["change"], "different-version")
        self.assertTrue(withdrawn_view["old"]["withdrawn"])
        self.assertEqual(withdrawn_view["old"]["version"], "1.0.0")
        self.assertEqual(withdrawn_view["new"]["version"], "2.0.0")
        self.assertEqual(withdrawn_view["declarations"]["changed"], {
            "executable": {"old": "bin/firefly", "new": "bin/firefly-v2"},
            "formats": {"old": ["gguf", "strata_pack"], "new": ["gguf"]},
        })
        withdrawn_diff = self.browse_compare_only(
            "--json", "--compare-old", SHARE, "--format-diff",
            data=b"alice/firefly-demo@2.0.0\n")
        self.assertEqual(withdrawn_diff.returncode, 0, withdrawn_diff.stderr)
        withdrawn_diff_view = json.loads(withdrawn_diff.stdout)
        self.assertTrue(withdrawn_diff_view["old"]["withdrawn"])
        withdrawn_format = withdrawn_diff_view["format_diff"]
        self.assertEqual((withdrawn_format["old_share"], withdrawn_format["new_share"]),
                         (SHARE, "alice/firefly-demo@2.0.0"))
        self.assertEqual((withdrawn_format["old_formats"],
                          withdrawn_format["new_formats"]),
                         (["gguf", "strata_pack"], ["gguf"]))
        self.assertEqual((withdrawn_format["added"], withdrawn_format["removed"]),
                         ([], ["strata_pack"]))
        self.assertTrue(withdrawn_format["changed"])
        self.assertEqual(self.snapshot(), after_withdraw)
        self.assertEqual(list(self.profile.iterdir()), [])

        cancel = self.browse("--json", "--compare-old", SHARE, data=b"\n")
        self.assertEqual(cancel.returncode, 0, cancel.stderr)
        self.assertEqual(json.loads(cancel.stdout),
                         {"status": "cancelled", "binding_written": False})
        unknown = self.browse("--json", "--compare-old", "alice/missing@1.0.0",
                              data=b"1\n")
        self.assertEqual(unknown.returncode, 1)
        self.assertEqual(unknown.stdout, b"")
        self.assertIn(b"unavailable:", unknown.stderr)
        self.assertIn(b"unknown old share", unknown.stderr)
        self.assertEqual(self.snapshot(), after_withdraw)
        self.assertEqual(list(self.profile.iterdir()), [])

        empty = json.loads(RAW)
        empty["id"] = "empty-decl"
        empty["name"] = "Empty Decl"
        empty["engine"] = dict(empty["engine"], engine_id="empty-decl",
                               executable="bin/firefly-empty", formats=[])
        empty_raw = browser.author.encode(empty)
        self.catalog("submit", "alice", sha256(empty_raw).hexdigest(), data=empty_raw)
        bob = json.loads(RAW)
        bob["id"] = "bob-demo"
        bob["name"] = "Firefly Demo"
        bob["engine"] = dict(bob["engine"], engine_id="bob-demo",
                             executable="bin/firefly-bob", formats=["basalt_pack"])
        bob_raw = browser.author.encode(bob)
        self.catalog("submit", "bob", sha256(bob_raw).hexdigest(), data=bob_raw)
        diff_before = self.snapshot()

        empty_diff = self.browse_compare_only(
            "--json", "--compare-old", "alice/empty-decl@1.0.0", "--format-diff",
            data=b"alice/firefly-demo@2.0.0\n")
        self.assertEqual(empty_diff.returncode, 0, empty_diff.stderr)
        empty_diff_view = json.loads(empty_diff.stdout)
        empty_format = empty_diff_view["format_diff"]
        self.assertEqual((empty_format["old_share"], empty_format["new_share"]),
                         ("alice/empty-decl@1.0.0", "alice/firefly-demo@2.0.0"))
        self.assertEqual((empty_format["old_formats"], empty_format["new_formats"]),
                         ([], ["gguf"]))
        self.assertEqual((empty_format["added"], empty_format["removed"]),
                         (["gguf"], []))
        self.assertTrue(empty_format["changed"])
        self.assertTrue(empty_format["old_unknown"])
        self.assertFalse(empty_format["new_unknown"])
        self.assertTrue(empty_format["declaration_only"])
        self.assertFalse(empty_format["runtime_tested"])
        self.assertEqual(self.snapshot(), diff_before)

        bob_diff = self.browse_compare_only(
            "--json", "--compare-old", "bob/bob-demo@1.0.0", "--format-diff",
            data=b"alice/firefly-demo@2.0.0\n")
        self.assertEqual(bob_diff.returncode, 0, bob_diff.stderr)
        bob_diff_view = json.loads(bob_diff.stdout)
        bob_format = bob_diff_view["format_diff"]
        self.assertEqual(bob_diff_view["change"], "different-id")
        self.assertEqual((bob_format["old_share"], bob_format["new_share"]),
                         ("bob/bob-demo@1.0.0", "alice/firefly-demo@2.0.0"))
        self.assertEqual((bob_format["old_formats"], bob_format["new_formats"]),
                         (["basalt_pack"], ["gguf"]))
        self.assertEqual((bob_format["added"], bob_format["removed"]),
                         (["gguf"], ["basalt_pack"]))
        self.assertTrue(bob_format["changed"])
        self.assertFalse(bob_format["old_unknown"])
        self.assertFalse(bob_format["new_unknown"])
        self.assertEqual(self.snapshot(), diff_before)
        self.assertEqual(list(self.profile.iterdir()), [])

    def test_browse_compare_old_rejects_changed_old_and_option_conflicts(self):
        package = json.loads(RAW)
        package["version"] = "2.0.0"
        package["engine"] = dict(package["engine"], executable="bin/firefly-v2",
                                 formats=["gguf"])
        raw2 = browser.author.encode(package)
        self.catalog("submit", "alice", sha256(raw2).hexdigest(), data=raw2)
        events = json.loads((self.store / "catalog").read_bytes()[32:].decode())
        changed_old = RAW.replace(b"Firefly Demo", b"Firefly Changed")
        events[0][2] = changed_old.decode()
        events[0][3] = sha256(changed_old).hexdigest()
        proc = self.start_browse("--json", "--compare-old", SHARE)
        self.assertIn(b"Available packages:", proc.stderr.readline())
        with browser.catalog.locked(self.store) as catalog_id:
            browser.catalog.save(self.store / "catalog", catalog_id, events)
        changed_snapshot = self.snapshot()
        rc, stdout, stderr = self.finish_browse(proc, b"alice/firefly-demo@2.0.0\n")
        self.assertEqual(rc, 1)
        self.assertEqual(stdout, b"")
        self.assertIn(b"old version changed since it was listed; refresh and choose again",
                      stderr)
        self.assertEqual(self.snapshot(), changed_snapshot)
        self.assertEqual(list(self.profile.iterdir()), [])

        conflict = self.browse("--pec", "--compare-old", SHARE, data=b"1\n")
        self.assertEqual(conflict.returncode, 1)
        self.assertEqual(conflict.stdout, b"")
        self.assertIn(b"choose --pec or --compare-old, not both", conflict.stderr)
        missing = self.browse("--compare-old", data=b"1\n")
        self.assertEqual(missing.returncode, 1)
        self.assertEqual(missing.stdout, b"")
        self.assertIn(b"expected an old share after --compare-old", missing.stderr)
        duplicate = self.browse("--json", "--compare-old", SHARE,
                                "--compare", SHARE, data=b"1\n")
        self.assertEqual(duplicate.returncode, 1)
        self.assertEqual(duplicate.stdout, b"")
        self.assertIn(b"use --compare-old once", duplicate.stderr)
        self.assertEqual(self.snapshot(), changed_snapshot)
        self.assertEqual(list(self.profile.iterdir()), [])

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

    def test_browse_pec_outputs_only_validated_public_description(self):
        newer = json.loads(RAW)
        newer["version"] = "2.0.0"
        newer["engine"] = dict(newer["engine"], executable="bin/firefly-v2")
        newer_raw = browser.author.encode(newer)
        newer_sha = sha256(newer_raw).hexdigest()
        self.catalog("submit", "alice", newer_sha, data=newer_raw)
        before = self.snapshot()
        expected_v2 = self.author_pec(newer_raw)
        result = self.browse("--pec", data=b"2\n")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, expected_v2)
        self.assertFalse(result.stdout.endswith(b"\n"))
        pec = json.loads(result.stdout)
        self.assertEqual(set(pec), {"schema", "contract", "engine_id",
                                    "executable", "args", "formats"})
        self.assertEqual((pec["schema"], pec["contract"], pec["engine_id"],
                          pec["executable"]),
                         (1, "plinth.engine/v1", "firefly-demo", "bin/firefly-v2"))
        self.assertEqual(pec, newer["engine"])
        self.assertIn(b"{model}", result.stdout)
        self.assertIn(b"{port}", result.stdout)
        self.assertLessEqual(len(result.stdout), 16 * 1024)
        self.assertNotIn(str(self.root).encode(), result.stdout)
        self.assertNotIn(str(self.profile).encode(), result.stdout)
        self.assertNotIn(str(self.engine).encode(), result.stdout)
        self.assertNotIn(str(self.params["build"]).encode(), result.stdout)
        self.assertNotIn(str(self.params["model"]).encode(), result.stdout)
        self.assertNotIn(SECRET, result.stdout)
        self.assertNotIn(b"confirmation", result.stdout)
        self.assertEqual(list(self.profile.iterdir()), [])
        self.assertEqual(self.snapshot(), before)
        expected_v1 = self.author_pec(RAW)
        only = self.browse_pec_only(data=(SHARE + "\n").encode())
        self.assertEqual(only.returncode, 0, only.stderr)
        self.assertEqual(only.stdout, expected_v1)
        self.assertIn(SHARE.encode(), only.stderr)
        self.assertEqual(self.snapshot(), before)

    def test_browse_pec_cancel_and_withdrawn_have_no_output(self):
        before = self.snapshot()
        for result in (self.browse("--pec", data=b"\n"),
                       self.browse_pec_only(data=b"q\n")):
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, b"")
            self.assertEqual(self.snapshot(), before)
            self.assertEqual(list(self.profile.iterdir()), [])
        newer = RAW.replace(b"1.0.0", b"2.0.0")
        newer_sha = sha256(newer).hexdigest()
        self.catalog("submit", "alice", newer_sha, data=newer)
        proc = self.start_browse("--pec")
        self.assertIn(b"Available packages:", proc.stderr.readline())
        self.catalog("withdraw", "alice", SHARE)
        changed = self.snapshot()
        rc, stdout, stderr = self.finish_browse(proc, b"1\n")
        self.assertEqual(rc, 1)
        self.assertEqual(stdout, b"")
        self.assertIn(b"unavailable:", stderr)
        self.assertIn(b"selection was withdrawn since it was listed; refresh and choose again",
                      stderr)
        self.assertEqual(self.snapshot(), changed)
        self.assertEqual(list(self.profile.iterdir()), [])

    def test_browse_pec_changed_same_entry_has_no_output(self):
        events = json.loads((self.store / "catalog").read_bytes()[32:].decode())
        changed = RAW.replace(b"Firefly Demo", b"Firefly Changed")
        changed_sha = sha256(changed).hexdigest()
        events[0][2] = changed.decode()
        events[0][3] = changed_sha
        proc = self.start_browse("--pec")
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
        self.assertEqual(self.snapshot(), changed_snapshot)
        self.assertEqual(list(self.profile.iterdir()), [])

    def test_browse_pec_invalid_description_has_no_output(self):
        package = json.loads(RAW)
        package["engine"] = dict(package["engine"], executable="../PRIVATE")
        bad_raw = browser.author.encode(package)
        bad_sha = sha256(bad_raw).hexdigest()
        events = json.loads((self.store / "catalog").read_bytes()[32:].decode())
        events[0][2] = bad_raw.decode()
        events[0][3] = bad_sha
        with browser.catalog.locked(self.store) as catalog_id:
            browser.catalog.save(self.store / "catalog", catalog_id, events)
        before = self.snapshot()
        result = self.browse_pec_only(data=b"1\n")
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout, b"")
        self.assertIn(b"unavailable:", result.stderr)
        self.assertNotIn(b"Traceback", result.stderr)
        self.assertNotIn(b"PRIVATE", result.stderr)
        self.assertEqual(self.snapshot(), before)
        full = self.browse("--pec", data=b"1\n")
        self.assertEqual(full.returncode, 1)
        self.assertEqual(full.stdout, b"")
        self.assertIn(b"unavailable:", full.stderr)
        conflict = self.browse("--pec", "--json", data=b"1\n")
        self.assertEqual(conflict.returncode, 1)
        self.assertEqual(conflict.stdout, b"")
        self.assertIn(b"unavailable:", conflict.stderr)
        self.assertEqual(self.snapshot(), before)
        self.assertEqual(list(self.profile.iterdir()), [])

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
