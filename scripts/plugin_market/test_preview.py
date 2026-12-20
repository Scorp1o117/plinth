"""Cross-module tests for the isolated catalog preview entry point."""

from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
with patch.object(sys, "path", [str(ROOT), *sys.path]):
    from scripts.plugin_market import preview as tool

SHARE = "alice/firefly-demo@1.0.0"


def digest(raw):
    return sha256(raw).hexdigest()


def cli(*args, raw=b""):
    return subprocess.run([sys.executable, "-IBS", str(Path(tool.__file__)), *args],
                          input=raw, capture_output=True, check=False)


class PreviewTest(unittest.TestCase):
    def setUp(self):
        self.raw = tool.FIREFLY.read_bytes()
        self.alice = tool.Account("alice")
        self.market = tool.Catalog([self.alice])
        self.market.submit(self.alice, self.raw, digest(self.raw))

    def test_both_commands_use_the_author_export_and_same_local_profile(self):
        author = tool.author
        exported = author.encode(author.run("export", author.encode({
            "package": author.run("template", b""), "local": {"build": "not-shared"}
        })))
        self.assertEqual(exported, self.raw)
        profile = dict(tool.DEMO, model="/fictional/model name", format="basalt_pack")
        local = json.dumps(profile)
        expected = author.preview(author.decode(exported), profile)
        for source, result in (
            ("catalog", cli(SHARE, local)),
            ("offline", cli("-", digest(exported), local, raw=exported)),
        ):
            self.assertEqual(result.returncode, 0, result.stderr)
            out = json.loads(result.stdout)
            self.assertEqual(out["preview"], expected)
            self.assertFalse(out["preview"]["declared"])
            self.assertEqual(out["preview"]["trust"], "external")
            entry = out["package"]
            self.assertEqual((entry["source"], entry["author"], entry["version"]),
                             (source, "alice", "1.0.0"))
            self.assertEqual(entry["sha256"], digest(exported))
            self.assertTrue(entry["digest_checked"])
            self.assertFalse(entry["verified"])

    def test_unlisted_export_has_no_claimed_author_and_keeps_original_digest(self):
        raw = self.raw.replace(b"1.0.0", b"1.0.1") + b"\n"
        result = cli("-", digest(raw), raw=raw)
        self.assertEqual(result.returncode, 0, result.stderr)
        entry = json.loads(result.stdout)["package"]
        self.assertIsNone(entry["author"])
        self.assertEqual(entry["sha256"], digest(raw))
        self.assertFalse(entry["verified"])

    def test_reject_tampering_before_preview_and_never_open_a_share_as_a_path(self):
        for result in (cli(str(tool.FIREFLY)), cli("alice/firefly-demo"),
                       cli("-", raw=self.raw),
                       cli("-", digest(self.raw), raw=self.raw + b" "),
                       cli("-", digest(self.raw + b" "), raw=self.raw + b" "),
                       cli("-", digest(self.raw), raw=b"x" * (tool.author.LIMIT + 1))):
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(result.stdout, b"")
            self.assertNotIn(b"Traceback", result.stderr)
        self.market._packages[SHARE] += b" "
        with self.assertRaisesRegex(ValueError, "digest mismatch"):
            tool.preview(self.market, SHARE, tool.DEMO)

    def test_withdrawal_applies_to_both_routes_before_author_preview(self):
        self.market.withdraw(self.alice, SHARE)
        with patch.object(tool.author, "preview") as render:
            with self.assertRaisesRegex(ValueError, "withdrawn"):
                tool.preview(self.market, SHARE, tool.DEMO)
            with self.assertRaisesRegex(ValueError, "withdrawn"):
                tool.preview(self.market, self.raw, tool.DEMO, expected=digest(self.raw))
            render.assert_not_called()

    def test_opaque_engine_must_pass_author_validation_on_both_routes(self):
        bad = self.raw.replace(b"1.0.0", b"1.0.1").replace(b"bin/firefly", b"../PRIVATE")
        item = self.market.submit(self.alice, bad, digest(bad))
        with self.assertRaises(tool.author.Invalid):
            tool.preview(self.market, item.share, tool.DEMO)
        with self.assertRaises(tool.author.Invalid):
            tool.preview(self.market, bad, tool.DEMO, expected=digest(bad))


if __name__ == "__main__":
    unittest.main()
