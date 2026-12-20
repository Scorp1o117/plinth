"""Only synthetic, non-executable files in private temporary profiles."""

from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
with patch.object(sys, "path", [str(ROOT), *sys.path]):
    from scripts.plugin_market import link
    from scripts.plugin_market.catalog import Account, Catalog
    from scripts.plugin_market.preview import FIREFLY, FIREFLY_SHA256 as SHA, preview

SHARE = "alice/firefly-demo@1.0.0"


class LinkTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.a, self.b = root / "alice", root / "bob"
        self.a.mkdir()
        self.b.mkdir()
        self.engine = root / "PRIVATE file"
        self.engine.write_bytes(b"never executed")
        self.raw = FIREFLY.read_bytes()
        self.alice = Account("alice")
        self.market = Catalog([self.alice, Account("bob")])
        self.market.submit(self.alice, self.raw, SHA)

    def cli(self, *args, raw=b"", reject=False):
        result = subprocess.run([sys.executable, "-IBS", link.__file__, *map(str, args)],
                                input=raw, capture_output=True, check=False)
        if reject:
            self.assertEqual(result.returncode, 1)
            self.assertFalse(result.stdout)
            self.assertNotIn(b"PRIVATE", result.stderr)
            self.assertNotIn(b"Traceback", result.stderr)
            return
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def test_two_profiles_exact_original_and_independent_revoke(self):
        for profile, route, raw, origin in (
            (self.a, (SHARE,), b"", "catalog"),
            (self.b, ("-", SHA), self.raw, "offline"),
        ):
            args = (profile, self.engine, *route)
            view = self.cli("preview", *args, raw=raw)
            self.assertEqual(view["preview"], preview(self.market, SHARE, link.DEMO)["preview"])
            self.assertEqual(view["package"]["source"], origin)
            self.cli("import", *args, raw=raw, reject=True)
            self.cli("import", *args, "--confirm", "wrong", raw=raw, reject=True)
            self.assertEqual(list(profile.iterdir()), [])
            result = self.cli("import", *args, "--confirm", view["confirmation"], raw=raw)
            self.assertEqual(result["trust"], "external")
            self.assertFalse(result["package"]["verified"])
            self.assertTrue(result["package"]["digest_checked"])
            self.assertEqual(result["package"]["source"], origin)
            self.assertTrue(link.binding.check(profile, SHA, self.engine)["bound"])
        self.cli("revoke", self.b, SHA, "--no", reject=True)
        self.assertTrue(link.binding.check(self.b, SHA, self.engine)["bound"])
        self.assertFalse(self.cli("revoke", self.b, SHA, "--confirm")["bound"])
        with link.binding.database(link.binding.location(self.b), "check") as db:
            self.assertEqual(db.execute("SELECT raw, binding FROM packages").fetchone(),
                             (self.raw, None))
        self.assertTrue(link.binding.check(self.a, SHA, self.engine)["bound"])
        self.assertEqual(self.engine.read_bytes(), b"never executed")

    def test_digest_case_and_rejected_revocations(self):
        mixed = SHA[:32].upper() + SHA[32:]
        for route, raw, digest in (
            (("-", SHA.upper()), self.raw, SHA.upper()),
            (("-", mixed), self.raw, mixed),
            ((SHARE,), b"", mixed),
        ):
            with self.subTest(route=route):
                args = (self.b, self.engine, *route)
                view = self.cli("preview", *args, raw=raw)
                self.cli("import", *args, "--confirm", view["confirmation"], raw=raw)
                for bad in ("f" * 64, digest[:-1], digest + "0", "G" + digest[1:],
                            " " + digest, digest + "\n"):
                    self.cli("revoke", self.b, bad, "--confirm", reject=True)
                    self.assertTrue(link.binding.check(self.b, SHA, self.engine)["bound"])
                result = self.cli("revoke", self.b, digest, "--confirm")
                self.assertEqual(result, {"bound": False, "sha256": SHA})
                with link.binding.database(link.binding.location(self.b), "check") as db:
                    self.assertEqual(db.execute("SELECT raw, binding FROM packages").fetchone(),
                                     (self.raw, None))
                self.assertEqual(self.engine.read_bytes(), b"never executed")

    def test_unlisted_offline_digest_change_even_with_updated_checksum(self):
        market = Catalog([])
        original = link.plan(market, self.raw, self.b, self.engine, expected=SHA)
        changed = self.raw + b" "
        with self.assertRaisesRegex(ValueError, "preview changed"):
            link.confirm_import(market, changed, self.b, self.engine,
                                confirmation=original["confirmation"], expected=sha256(changed).hexdigest())
        self.assertEqual(list(self.b.iterdir()), [])
        result = link.confirm_import(market, self.raw, self.b, self.engine,
                                     confirmation=original["confirmation"], expected=SHA)
        self.assertIsNone(result["package"]["author"])
        self.assertFalse(result["package"]["verified"])
        self.assertEqual(result["trust"], "external")

    def test_withdrawal_after_preview_rejects_either_route(self):
        routes = [(SHARE, None), (self.raw, SHA)]
        plans = [link.plan(self.market, src, self.b, self.engine, expected=sha)
                 for src, sha in routes]
        self.market.withdraw(self.alice, SHARE)
        for (src, sha), view in zip(routes, plans):
            with self.assertRaisesRegex(ValueError, "withdrawn"):
                link.confirm_import(self.market, src, self.b, self.engine,
                                    confirmation=view["confirmation"], expected=sha)
        self.assertEqual(list(self.b.iterdir()), [])

    def test_changed_share_digest_route_parameters_and_selection_need_new_consent(self):
        def confirm(source, token, profile=None, **kwargs):
            with self.assertRaises(ValueError):
                link.confirm_import(self.market, source, profile or self.b, self.engine,
                                    confirmation=token, **kwargs)

        token = link.plan(self.market, SHARE, self.b, self.engine)["confirmation"]
        other = self.raw.replace(b"1.0.0", b"1.0.1")
        digest = sha256(other).hexdigest()
        item = self.market.submit(self.alice, other, digest)
        confirm(item.share, token)
        confirm(SHARE, token, self.a)
        confirm(SHARE, token, params=dict(link.DEMO, port=9001))
        confirm(self.raw, token, expected=SHA)
        offline = link.plan(self.market, other, self.b, self.engine, expected=digest)
        confirm(other + b" ", offline["confirmation"], expected=digest)
        confirm(other + b" ", offline["confirmation"], expected=sha256(other + b" ").hexdigest())
        self.market._packages[SHARE] += b" "
        confirm(SHARE, token)
        self.market._packages[SHARE] = self.raw
        self.engine.write_bytes(b"changed")
        confirm(SHARE, token)
        self.assertEqual(list(self.a.iterdir()), [])
        self.assertEqual(list(self.b.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
