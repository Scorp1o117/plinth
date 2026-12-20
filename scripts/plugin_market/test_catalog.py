from dataclasses import FrozenInstanceError
from hashlib import sha256
import json
import unittest

from catalog import Account, Catalog


def package(**changes):
    doc = dict(id="firefly-demo", version="1.0.0", name="Firefly Demo",
               kind="engine", schemaVersion=1, engine={"executable": "never-run"})
    return json.dumps(doc | changes, indent=2).encode() + b"\n"


def digest(data):
    return sha256(data).hexdigest()


class CatalogTest(unittest.TestCase):
    def setUp(self):
        self.alice = Account("alice")
        self.bob = Account("bob")
        self.market = Catalog([self.alice, self.bob])
        self.data = package()

    def publish(self, data=None):
        data = self.data if data is None else data
        return self.market.submit(self.alice, data, digest(data))

    def test_second_user_needs_only_public_share(self):
        first = self.publish()
        second = self.publish(package(version="2.0.0-rc+1"))
        self.assertEqual(first.share, "alice/firefly-demo@1.0.0")
        self.assertEqual(self.market.search(" FLY DE "), [first, second])
        self.assertEqual(self.market.search("alice/firefly-demo@2"), [second])
        self.assertEqual(self.market.search("bob"), [])
        preview, data = self.market.fetch(first.share)
        self.assertEqual(data, self.data)
        self.assertEqual(preview.version, "1.0.0")
        self.assertEqual(preview.source, "catalog")
        offline = self.market.offline(data)
        self.assertEqual(offline.source, "offline")
        for item in (preview, offline):
            self.assertEqual(item.author, "alice")
            self.assertEqual(item.share, first.share)
            self.assertEqual(item.sha256, digest(self.data))
            self.assertTrue(item.digest_checked)
            self.assertFalse(item.verified)
        with self.assertRaises(FrozenInstanceError):
            preview.verified = True
        for key in ("bob/firefly-demo@1.0.0", "alice/firefly-demo", first.share + "0"):
            with self.assertRaisesRegex(ValueError, "unknown"):
                self.market.fetch(key)

    def test_unlisted_offline_bytes_do_not_inherit_ownership(self):
        self.publish()
        local = package(version="3.7")
        preview = self.market.offline(local)
        self.assertIsNone(preview.author)
        self.assertIsNone(preview.share)
        self.assertFalse(preview.digest_checked)
        checked = self.market.offline(local, digest(local))
        self.assertTrue(checked.digest_checked)
        self.assertFalse(checked.verified)
        self.assertEqual(len(self.market.search()), 1)

    def test_no_impersonation_or_overwrite(self):
        first = self.publish()
        new = package(version="2")
        for account in (self.bob, Account("alice")):
            with self.assertRaises(ValueError):
                self.market.submit(account, new, digest(new))
            with self.assertRaises(ValueError):
                self.market.withdraw(account, first.share)
        with self.assertRaisesRegex(ValueError, "already used"):
            self.publish(package(name="replacement"))
        self.assertEqual(self.market.fetch(first.share), (first, self.data))

    def test_digest_checked_on_ingress_storage_and_offline(self):
        altered = self.data + b" "
        with self.assertRaisesRegex(ValueError, "digest"):
            self.market.submit(self.bob, altered, digest(self.data))
        self.assertEqual(self.market.search(), [])
        first = self.publish()
        with self.assertRaisesRegex(ValueError, "digest"):
            self.market.offline(altered, digest(altered))
        self.market._packages[first.share] = altered  # simulate storage corruption
        with self.assertRaisesRegex(ValueError, "digest"):
            self.market.fetch(first.share)

    def test_withdrawal_keeps_owner_and_version_reserved(self):
        first = self.publish()
        self.market.withdraw(self.alice, first.share)
        self.assertEqual(self.market.search(), [])
        with self.assertRaisesRegex(ValueError, "withdrawn"):
            self.market.fetch(first.share)
        with self.assertRaisesRegex(ValueError, "withdrawn"):
            self.market.offline(self.data)
        with self.assertRaisesRegex(ValueError, "already used"):
            self.publish()
        new = package(version="2")
        with self.assertRaisesRegex(ValueError, "owner"):
            self.market.submit(self.bob, new, digest(new))
        self.assertEqual(self.market.search(), [])
        self.assertEqual(self.publish(new).version, "2")

    def test_reject_malformed_envelopes_without_indexing(self):
        for data in (b"[]", b"\xff", b"{", package(kind="other"), package(engine=[]),
                     package(schemaVersion=True), package(schemaVersion=2),
                     package(id="bob/alias"), package(version=""), package(name=" "),
                     package(verified=True), package(author="alice"), package(source="official"),
                     package().replace(b'{', b'{"id":"other",', 1)):
            with self.subTest(data=data), self.assertRaises(ValueError):
                self.publish(data)
        self.assertEqual(self.market.search(), [])
