"""Separate command processes, two synthetic profiles, no executable engine."""

from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
with patch.object(sys, "path", [str(ROOT), *sys.path]):
    from scripts.plugin_market import private_catalog as tool
    from scripts.plugin_market.preview import FIREFLY

RAW = FIREFLY.read_bytes() + b"\n"
SHA = sha256(RAW).hexdigest()
SHARE = "alice/firefly-demo@1.0.0"


class PrivateCatalogTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        self.store = root / "market"
        self.a, self.b = root / "alice", root / "bob"
        self.a.mkdir()
        self.b.mkdir()
        self.engine = root / "PRIVATE"
        self.engine.write_bytes(b"synthetic")
        self.call("init")

    def command(self, *args):
        return [sys.executable, "-IBS", tool.__file__, str(self.store), *map(str, args)]

    def call(self, *args, data=b"", reject=False):
        proc = subprocess.run(self.command(*args), input=data, capture_output=True, timeout=10)
        if reject:
            self.assertEqual(proc.returncode, 1, proc.stdout)
            self.assertFalse(proc.stdout)
            self.assertNotIn(b"Traceback", proc.stderr)
            self.assertNotIn(b"PRIVATE", proc.stderr)
            return proc.stderr
        self.assertEqual(proc.returncode, 0, proc.stderr)
        return proc.stdout if args[0] == "fetch" else json.loads(proc.stdout)

    def test_init_retries_after_transient_storage_failure(self):
        for target, name in ((os, "open"), (os, "fsync"), (os, "link"),
                             (Path, "unlink"), (tool.binding, "publish")):
            with self.subTest(name=name):
                self.store = self.store.with_name(name)
                before = set(self.store.parent.iterdir())
                original = getattr(target, name)
                failed = False

                def fail_once(*args, **kwargs):
                    nonlocal failed
                    if failed or (name == "open" and Path(args[0]).name != "owner"):
                        return original(*args, **kwargs)
                    failed = True
                    raise OSError("synthetic failure")

                with patch.object(target, name, fail_once):
                    with self.assertRaisesRegex(OSError, "synthetic failure"):
                        tool.main([self.store, "init"])
                self.assertTrue(failed)
                self.assertEqual(set(self.store.parent.iterdir()), before)
                self.call("init")
                self.assertEqual(self.call("search"), [])

    def test_init_cannot_replace_empty_competing_directory(self):
        self.store = self.store.with_name("race")
        publish = tool.binding.publish
        winner = []

        def compete(stage, destination):
            destination.mkdir(mode=0o700)
            winner.append(destination.stat())
            publish(stage, destination)

        with patch.object(tool.binding, "publish", compete):
            with self.assertRaises(OSError):
                tool.main([self.store, "init"])
        self.assertTrue(os.path.samestat(winner[0], self.store.stat()))
        self.assertEqual(list(self.store.iterdir()), [])

    def test_failed_init_preserves_replaced_stage_entry_and_old_debris(self):
        old = self.store.with_name(".plinth-catalog-init-old")
        old.mkdir()
        (old / "owner").write_bytes(b"keep")
        self.store = self.store.with_name("replacement")
        replacement = self.store.with_name("other")
        replacement.write_bytes(b"foreign")
        staged = []

        def replace_owner(stage, destination):
            staged.append(stage)
            replacement.replace(stage / "owner")
            raise OSError("publication failed")

        with patch.object(tool.binding, "publish", replace_owner):
            with self.assertRaises(ValueError):
                tool.main([self.store, "init"])
        self.assertFalse(self.store.exists())
        self.call("init")
        self.assertEqual((staged[0] / "owner").read_bytes(), b"foreign")
        self.assertEqual((old / "owner").read_bytes(), b"keep")

    def test_submit_preview_and_confirmation_keep_explicit_source_and_version(self):
        before = self.snapshot()
        original_bytes = (self.store / "catalog").read_bytes()
        preview = self.call("submit-preview", "alice", SHA, data=RAW)
        self.assertEqual(preview["status"], "submission-preview")
        self.assertEqual((preview["author"], preview["share"], preview["id"],
                          preview["version"], preview["name"]),
                         ("alice", SHARE, "firefly-demo", "1.0.0", "Firefly Demo"))
        self.assertEqual((preview["source"], preview["sha256"],
                          preview["digest_checked"], preview["verified"]),
                         ("catalog", SHA, True, False))
        self.assertEqual(len(preview["confirmation"]), 64)
        self.assertFalse(preview["catalog_written"])
        preview_text = json.dumps(preview).encode()
        self.assertNotIn(b"PRIVATE", preview_text)
        self.assertNotIn(str(self.store).encode(), preview_text)
        self.assertEqual(self.snapshot(), before)
        self.assertEqual((self.store / "catalog").read_bytes(), original_bytes)
        token = preview["confirmation"]

        wrong = self.call("submit", "alice", SHA, "--confirm", "wrong",
                          data=RAW, reject=True)
        self.assertIn(b"submission preview changed; preview and confirm again", wrong)
        empty = self.call("submit", "alice", SHA, "--confirm", "",
                          data=RAW, reject=True)
        self.assertIn(b"confirm the submission preview first", empty)
        bob_token = self.call("submit", "bob", SHA, "--confirm", token,
                              data=RAW, reject=True)
        self.assertIn(b"submission preview changed; preview and confirm again", bob_token)
        changed = RAW.replace(b"1.0.0", b"2.0.0")
        changed_digest = sha256(changed).hexdigest()
        changed_token = self.call("submit", "alice", changed_digest, "--confirm", token,
                                  data=changed, reject=True)
        self.assertIn(b"submission preview changed; preview and confirm again", changed_token)
        self.assertEqual(self.snapshot(), before)
        self.assertEqual((self.store / "catalog").read_bytes(), original_bytes)
        self.assertEqual(self.call("search"), [])

        original_store = self.store
        self.store = original_store.with_name("second")
        self.call("init")
        second = self.call("submit-preview", "alice", SHA, data=RAW)
        self.assertNotEqual(second["confirmation"], token)
        cross = self.call("submit", "alice", SHA, "--confirm", token,
                          data=RAW, reject=True)
        self.assertIn(b"submission preview changed; preview and confirm again", cross)
        second_entry = self.call("submit", "alice", SHA,
                                 "--confirm", second["confirmation"], data=RAW)
        self.assertEqual(second_entry["share"], SHARE)
        self.store = original_store
        self.assertEqual((self.store / "catalog").read_bytes(), original_bytes)

        entry = self.call("submit", "alice", SHA, "--confirm", token, data=RAW)
        self.assertEqual(entry, {
            "id": "firefly-demo", "version": "1.0.0", "name": "Firefly Demo",
            "sha256": SHA, "source": "catalog", "digest_checked": True,
            "author": "alice", "verified": False, "share": SHARE,
        })
        self.assertNotIn("confirmation", entry)
        self.assertEqual(self.call("search"), [entry])
        self.assertEqual(self.call("fetch", SHARE), RAW)
        self.assertEqual([list(self.a.iterdir()), list(self.b.iterdir())], [[], []])

        params = {"build": str(self.store.parent / "build"),
                  "model": str(self.store.parent / "model.gguf"),
                  "format": "gguf", "port": 9300, "context": 2048, "gpu_layers": 0}
        browse = subprocess.run(
            [sys.executable, "-IBS", str(ROOT / "scripts/plugin_market/browse.py"),
             str(self.store), str(self.b), str(self.engine), json.dumps(params), "--json"],
            input=(SHARE + chr(10)).encode(), capture_output=True, timeout=10)
        self.assertEqual(browse.returncode, 0, browse.stderr)
        view = json.loads(browse.stdout)
        self.assertEqual((view["selection"]["share"], view["version"], view["source"],
                          view["preview"]["package"]["sha256"]),
                         (SHARE, "1.0.0", "catalog", SHA))
        self.assertFalse(view["binding_written"])
        self.assertTrue(view["permissions"]["import_requires_separate_confirmation"])
        self.assertEqual(list(self.b.iterdir()), [])
        self.assertEqual(self.call("fetch", SHARE), RAW)

    def test_restart_withdraw_and_reject_both_old_confirmations(self):
        entry = self.call("submit", "alice", SHA, data=RAW)
        self.assertEqual(entry["share"], SHARE)
        self.assertEqual(self.call("search", "firefly"), [entry])
        offline = self.b / "offline.json"
        offline.write_bytes(self.call("fetch", SHARE))
        self.assertEqual(offline.read_bytes(), RAW)
        self.call("withdraw", "bob", SHARE, reject=True)
        changed = RAW + b" "
        self.call("submit", "alice", sha256(changed).hexdigest(), data=changed, reject=True)
        self.assertEqual(self.call("fetch", SHARE), RAW)

        first = (self.a, self.engine, SHARE)
        token = self.call("preview", *first)["confirmation"]
        self.assertTrue(self.call("import", *first, "--confirm", token)["bound"])
        plans = []
        for route, data, origin in (((SHARE,), b"", "catalog"),
                                    (("-", SHA), offline.read_bytes(), "offline")):
            args = (self.b, self.engine, *route)
            view = self.call("preview", *args, data=data)
            self.assertEqual(view["package"]["source"], origin)
            self.assertFalse(view["package"]["verified"])
            plans.append((args, data, view["confirmation"]))
        self.call("withdraw", "alice", SHARE)
        for args, data, token in plans:
            error = self.call("import", *args, "--confirm", token, data=data, reject=True)
            self.assertIn(b"withdrawn", error)
        self.assertEqual(self.call("search"), [])
        self.call("fetch", SHARE, reject=True)
        self.call("submit", "alice", SHA, data=RAW, reject=True)
        self.assertEqual(list(self.b.iterdir()), [offline])
        self.assertEqual(offline.read_bytes(), RAW)
        self.assertTrue(tool.binding.check(self.a, SHA, self.engine)["bound"])
        self.assertEqual(self.engine.read_bytes(), b"synthetic")

    def test_withdrawal_before_first_import_across_processes(self):
        self.call("submit", "alice", SHA, data=RAW)
        if os.name == "nt":
            # Both spellings address the same directory on case-insensitive volumes.
            alias = self.store.with_name(self.store.name.upper())
            if alias.exists() and alias.samefile(self.store):
                self.store = alias
        offline = self.call("fetch", SHARE)
        self.assertEqual(offline, RAW)
        profile = self.b / "test profile"
        profile.mkdir()
        plans = []
        for route, data in (((SHARE,), b""), (("-", SHA.upper()), offline)):
            args = (profile, self.engine, *route)
            view = self.call("preview", *args, data=data)
            plans.append((args, data, view["confirmation"]))
        self.call("withdraw", "alice", SHARE)
        for args, data, token in plans:
            error = self.call("import", *args, "--confirm", token, data=data, reject=True)
            self.assertIn(b"withdrawn", error)
        self.assertEqual(list(profile.iterdir()), [])
        self.assertEqual(self.engine.read_bytes(), b"synthetic")

    def test_confirmation_cannot_move_to_an_identical_catalog(self):
        self.call("submit", "alice", SHA, data=RAW)
        args = (self.b, self.engine, SHARE)
        token = self.call("preview", *args)["confirmation"]
        self.store = self.store.with_name("second")
        self.call("init")
        self.call("submit", "alice", SHA, data=RAW)
        self.call("import", *args, "--confirm", token, reject=True)
        self.assertEqual(list(self.b.iterdir()), [])

    def test_confirm_update_withdraw_and_explicit_rollback(self):
        newer = RAW.replace(b"1.0.0", b"2.0.0")
        digest = sha256(newer).hexdigest()
        self.call("submit", "alice", SHA, data=RAW)
        alice = (self.a, self.engine, SHARE)
        first = (self.b, self.engine, SHARE)
        self.assertEqual(self.call("fetch", SHARE), RAW)
        for args in (alice, first):
            token = self.call("preview", *args)["confirmation"]
            self.call("import", *args, reject=True)
            self.assertEqual(list(args[0].iterdir()), [])
            self.assertEqual(self.call("import", *args, "--confirm", token)["sha256"], SHA)

        entry = self.call("submit", "alice", digest, data=newer)
        copy = self.b / "offline.json"
        copy.write_bytes(self.call("fetch", entry["share"]))
        self.assertEqual(copy.read_bytes(), newer)
        selected = self.b / "selected-v2"
        selected.write_bytes(b"inert v2")
        second = (self.b, selected, entry["share"])
        self.call("import", *second, reject=True)
        self.call("import", *second, "--confirm", token, reject=True)
        with self.assertRaisesRegex(ValueError, "no active binding"):
            tool.binding.check(self.b, digest, selected)
        update = self.call("preview", *second)["confirmation"]
        self.assertTrue(self.call("import", *second, "--confirm", update)["bound"])
        self.assertEqual(tool.binding.check(self.b, digest, selected)["version"], "2.0.0")
        # Retire the old reference only after the new one is usable.
        with self.assertRaises(ValueError):
            tool.link.revoke(self.b, SHA)
        self.assertTrue(tool.binding.check(self.b, SHA, self.engine)["bound"])
        tool.link.revoke(self.b, SHA, confirmed=True)

        # Alice has no v2 binding that could mask a stale confirmation failure.
        pending = (self.a, self.engine, entry["share"])
        stale = self.call("preview", *pending)["confirmation"]
        self.call("withdraw", "alice", entry["share"])
        error = self.call("import", *pending, "--confirm", stale, reject=True)
        self.assertIn(b"withdrawn", error)
        self.assertTrue(tool.binding.check(self.b, digest, selected)["bound"])
        self.assertEqual(self.call("fetch", SHARE), RAW)

        self.call("import", *first, reject=True)
        self.call("import", *first, "--confirm", update, reject=True)
        with self.assertRaisesRegex(ValueError, "no active binding"):
            tool.binding.check(self.b, SHA, self.engine)
        rollback = self.call("preview", *first)["confirmation"]
        self.call("import", *first, "--confirm", rollback)
        self.assertEqual(tool.binding.check(self.b, SHA, self.engine)["version"], "1.0.0")
        self.assertTrue(tool.binding.check(self.b, digest, selected)["bound"])
        tool.link.revoke(self.b, digest, confirmed=True)
        with self.assertRaisesRegex(ValueError, "no active binding"):
            tool.binding.check(self.b, digest, selected)
        for profile in (self.a, self.b):
            self.assertTrue(tool.binding.check(profile, SHA, self.engine)["bound"])
        self.assertEqual(copy.read_bytes(), newer)
        self.assertEqual(selected.read_bytes(), b"inert v2")
        self.assertEqual(self.engine.read_bytes(), b"synthetic")

    def test_update_rollback_preview_scope_and_two_profile_isolation(self):
        root = self.store.parent
        alice_file = root / "alice-selected"
        bob_file = root / "bob-selected"
        alice_file.write_bytes(b"inert alice selection")
        bob_file.write_bytes(b"inert bob selection")
        newer = RAW.replace(b"1.0.0", b"2.0.0")
        digest2 = sha256(newer).hexdigest()
        self.call("submit", "alice", SHA, data=RAW)
        share2 = self.call("submit", "alice", digest2, data=newer)["share"]
        self.assertEqual(share2, "alice/firefly-demo@2.0.0")

        def bind(profile, selected, share):
            preview = self.call("preview", profile, selected, share)
            result = self.call("import", profile, selected, share,
                               "--confirm", preview["confirmation"])
            self.assertTrue(result["bound"])
            return preview

        # Alice holds v2; Bob independently holds v1, then explicitly updates v2.
        bind(self.a, alice_file, share2)
        bind(self.b, bob_file, SHARE)
        update = bind(self.b, bob_file, share2)
        self.assertTrue(tool.binding.check(self.b, digest2, bob_file)["bound"])
        # Complete the documented update step before an explicit rollback:
        # clear Bob's old v1 reference while leaving Alice's v2 binding alone.
        tool.link.revoke(self.b, SHA, confirmed=True)
        with self.assertRaisesRegex(ValueError, "no active binding"):
            tool.binding.check(self.b, SHA, bob_file)
        self.assertTrue(tool.binding.check(self.a, digest2, alice_file)["bound"])

        def profile_snapshot(profile):
            return {path.relative_to(profile):
                    (path.stat().st_mtime_ns, path.read_bytes() if path.is_file() else None)
                    for path in profile.rglob("*")}

        before = self.snapshot()
        alice_before = profile_snapshot(self.a)
        # Bob explicitly previews rollback to v1; target version/digest and
        # confirmation belong to Bob's profile and selected file, not Alice's.
        rollback = self.call("preview", self.b, bob_file, SHARE)
        self.assertEqual((rollback["package"]["author"], rollback["package"]["id"]),
                         ("alice", "firefly-demo"))
        self.assertEqual(rollback["package"]["version"], "1.0.0")
        self.assertEqual(rollback["package"]["sha256"], SHA)
        self.assertEqual((rollback["package"]["source"],
                          rollback["package"]["digest_checked"],
                          rollback["package"]["verified"]),
                         ("catalog", True, False))
        self.assertTrue(Path(rollback["profile"]).samefile(self.b))
        self.assertTrue(Path(rollback["local"]["path"]).samefile(bob_file))
        self.assertEqual(rollback["local"]["sha256"],
                         sha256(b"inert bob selection").hexdigest())
        self.assertNotEqual(rollback["local"]["sha256"],
                            sha256(alice_file.read_bytes()).hexdigest())
        self.assertTrue(rollback["confirmation"])
        self.assertNotEqual(rollback["confirmation"], update["confirmation"])
        self.assertNotIn("start_confirmation", rollback)
        self.assertNotIn(str(alice_file), json.dumps(rollback))
        self.assertEqual(self.snapshot(), before)
        self.assertEqual(profile_snapshot(self.a), alice_before)

        stale = self.call("import", self.b, bob_file, SHARE,
                          "--confirm", update["confirmation"], reject=True)
        self.assertIn(b"preview changed, review and confirm again", stale)
        cross = self.call("import", self.a, alice_file, SHARE,
                          "--confirm", rollback["confirmation"], reject=True)
        self.assertIn(b"preview and confirm this selection", cross)
        self.assertEqual(self.snapshot(), before)
        self.assertEqual(profile_snapshot(self.a), alice_before)
        self.assertTrue(tool.binding.check(self.a, digest2, alice_file)["bound"])
        self.assertTrue(tool.binding.check(self.b, digest2, bob_file)["bound"])
        with self.assertRaisesRegex(ValueError, "no active binding"):
            tool.binding.check(self.a, SHA, alice_file)

        imported = self.call("import", self.b, bob_file, SHARE,
                             "--confirm", rollback["confirmation"])
        self.assertTrue(imported["bound"])
        self.assertEqual((imported["sha256"], imported["package"]["version"]),
                         (SHA, "1.0.0"))
        self.assertNotIn("start_confirmation", imported)
        self.assertEqual(tool.binding.check(self.b, SHA, bob_file)["version"], "1.0.0")
        self.assertTrue(tool.binding.check(self.b, digest2, bob_file)["bound"])
        self.assertTrue(tool.binding.check(self.a, digest2, alice_file)["bound"])
        with self.assertRaisesRegex(ValueError, "no active binding"):
            tool.binding.check(self.a, SHA, alice_file)
        self.assertEqual(profile_snapshot(self.a), alice_before)
        self.assertEqual(alice_file.read_bytes(), b"inert alice selection")
        self.assertEqual(bob_file.read_bytes(), b"inert bob selection")

    def test_same_name_from_another_catalog_cannot_replace_a_binding(self):
        self.call("submit", "alice", SHA, data=RAW)
        original = (self.b, self.engine, SHARE)
        token = self.call("preview", *original)["confirmation"]
        self.call("import", *original, "--confirm", token)
        other = self.b / "different-file"
        other.write_bytes(b"inert alternative")
        # Keep the profile and selected file fixed when changing the source.
        previous = self.call("preview", self.b, other, SHARE)["confirmation"]
        for name, raw in (("identical", RAW), ("different", RAW + b" ")):
            with self.subTest(name=name):
                self.store = self.store.with_name(name)
                self.call("init")
                digest = sha256(raw).hexdigest()
                entry = self.call("submit", "bob", digest, data=raw)
                args = (self.b, other, entry["share"])
                view = self.call("preview", *args)
                self.assertEqual(view["package"]["author"], "bob")
                self.assertFalse(view["package"]["verified"])
                error = self.call("import", *args, "--confirm", previous, reject=True)
                self.assertIn(b"preview changed", error)
                if digest != SHA:
                    with self.assertRaisesRegex(ValueError, "no active binding"):
                        tool.binding.check(self.b, digest, other)
                result = self.call("import", *args, "--confirm", view["confirmation"],
                                   reject=digest == SHA)
                if digest == SHA:
                    self.assertIn(b"revoke the existing binding first", result)
                else:
                    self.assertEqual(tool.binding.check(self.b, digest, other)["trust"], "external")
                self.assertTrue(tool.binding.check(self.b, SHA, self.engine)["bound"])
                self.assertEqual(self.engine.read_bytes(), b"synthetic")
                self.assertEqual(other.read_bytes(), b"inert alternative")

    def snapshot(self):
        root = self.store.parent
        return {p.relative_to(root): (p.stat().st_mtime_ns, p.read_bytes() if p.is_file() else None)
                for p in root.rglob("*")}

    def test_compare_update_and_rollback_preserves_both_profiles(self):
        newer = RAW.replace(b"1.0.0", b"2.0.0")
        digest = sha256(newer).hexdigest()
        self.call("submit", "alice", SHA, data=RAW)
        share = self.call("submit", "alice", digest, data=newer)["share"]
        empty = self.snapshot()
        self.call("compare", self.a, self.engine, SHA, share, reject=True)
        self.assertEqual(self.snapshot(), empty)
        for profile, source in ((self.a, SHARE), (self.b, share)):
            args = (profile, self.engine, source)
            token = self.call("preview", *args)["confirmation"]
            self.call("import", *args, "--confirm", token)

        before = self.snapshot()
        update = self.call("compare", self.a, self.engine, SHA.upper(), share)
        self.assertEqual(update["change"], "different-version")
        self.assertEqual(update["current"]["version"], "1.0.0")
        self.assertEqual(update["target"]["version"], "2.0.0")
        self.assertEqual(update["target"]["sha256"], digest)
        self.assertFalse(update["target"]["withdrawn"])
        self.assertTrue(update["old_binding_retained"])
        self.assertNotIn("confirmation", update)
        self.assertNotIn(self.engine.name, json.dumps(update))
        self.call("compare", self.a, self.engine, SHA, "alice/firefly-demo@missing", reject=True)
        self.call("compare", self.b, self.engine, SHA, share, reject=True)
        self.call("compare", self.a, self.engine, SHA, share, "--confirm", token, reject=True)
        self.assertEqual(self.snapshot(), before)

        self.call("withdraw", "alice", share)
        before = self.snapshot()
        blocked = self.call("compare", self.a, self.engine, SHA, share)
        self.assertTrue(blocked["target"]["withdrawn"])
        self.call("fetch", share, reject=True)
        rollback = self.call("compare", self.b, self.engine, digest, SHARE)
        self.assertTrue(rollback["current"]["catalog_match"]["withdrawn"])
        self.assertEqual(rollback["current"]["sha256"], digest)
        self.assertFalse(rollback["target"]["withdrawn"])
        self.assertEqual(rollback["target"]["sha256"], SHA)
        self.assertTrue(rollback["old_binding_retained"])
        self.assertTrue(tool.binding.check(self.b, digest, self.engine)["bound"])
        self.assertEqual(self.snapshot(), before)

    def test_compare_does_not_infer_origin_from_name_or_digest(self):
        self.call("submit", "alice", SHA, data=RAW)
        args = (self.b, self.engine, SHARE)
        token = self.call("preview", *args)["confirmation"]
        self.call("import", *args, "--confirm", token)
        for name, raw, change in (("same", RAW, "same-package"),
                                  ("changed", RAW + b" ", "same-version-different-digest"),
                                  ("other", RAW.replace(b"firefly-demo", b"other-id"), "different-id")):
            with self.subTest(name=name):
                self.store = self.store.with_name(name)
                self.call("init")
                digest = sha256(raw).hexdigest()
                share = self.call("submit", "bob", digest, data=raw)["share"]
                before = self.snapshot()
                view = self.call("compare", self.b, self.engine, SHA, share)
                self.assertEqual(view["change"], change)
                self.assertEqual(view["current"]["source"], "unknown")
                self.assertEqual(view["current"]["catalog_match"] is None, digest != SHA)
                self.assertEqual(view["target"]["source"], "catalog")
                self.assertEqual(view["target"]["author"], "bob")
                self.assertTrue(view["target"]["digest_checked"])
                self.assertFalse(view["target"]["verified"])
                self.assertFalse(view["author_authenticated"])
                self.assertEqual(self.snapshot(), before)

    def test_concurrent_writers_and_held_lock(self):
        with tool.locked(self.store):
            error = self.call("submit", "alice", SHA, data=RAW, reject=True)
            self.assertIn(b"catalog busy", error)
        with subprocess.Popen(self.command("submit", "alice", SHA), stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as left, \
             subprocess.Popen(self.command("submit", "bob", SHA), stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as right:
            for proc in (left, right):
                proc.stdin.write(RAW)
                proc.stdin.close()
            self.assertEqual(sorted(p.wait(timeout=10) for p in (left, right)), [0, 1])
        winner, = self.call("search")
        self.assertEqual(self.call("fetch", winner["share"]), RAW)
        with tool.locked(self.store):
            error = self.call("withdraw", winner["author"], winner["share"], reject=True)
            self.assertIn(b"catalog busy", error)
        self.assertEqual(self.call("search"), [winner])

    def test_withdrawal_cannot_interleave_with_binding_commit(self):
        self.call("submit", "alice", SHA, data=RAW)
        args = (self.b, self.engine, SHARE)
        token = self.call("preview", *args)["confirmation"]
        bind = tool.binding.bind

        def competing_withdrawal(*inputs):
            self.call("withdraw", "alice", SHARE, reject=True)
            return bind(*inputs)

        with patch.object(tool.binding, "bind", competing_withdrawal):
            result = tool.main([self.store, "import", *args, "--confirm", token])
        self.assertTrue(result["bound"])
        self.call("withdraw", "alice", SHARE)
        self.assertTrue(tool.binding.check(self.b, SHA, self.engine)["bound"])

    def test_posix_private_catalog_rejects_owner_and_mode_mismatches(self):
        if os.name != "posix" or not hasattr(os, "getuid"):
            self.skipTest("POSIX ownership and mode checks are unavailable")
        self.call("submit", "alice", SHA, data=RAW)
        args = (self.b, self.engine, SHARE)
        token = self.call("preview", *args)["confirmation"]
        self.call("import", *args, "--confirm", token)
        store = self.b / ".plinth-engine-bindings-v1"
        for path in (self.store, self.store / "owner", self.store / "catalog",
                     store, store / "owner", tool.binding.location(self.b)):
            self.assertEqual(path.stat().st_mode & 0o077, 0)
        before = self.snapshot()

        # Control: the owner with private modes can read the catalog and check
        # the binding without changing either directory.
        self.assertEqual(self.call("fetch", SHARE), RAW)
        self.assertTrue(tool.binding.check(self.b, SHA, self.engine)["bound"])

        # Owner mismatch with private modes intact rejects catalog and binding.
        owner = os.getuid()
        with patch.object(os, "getuid", return_value=owner ^ 1):
            for action in (("fetch", SHARE), ("withdraw", "alice", SHARE)):
                with self.assertRaises(ValueError) as caught:
                    tool.main([self.store, *action])
                self.assertEqual(str(caught.exception), tool.binding.CONFLICT)
            with self.assertRaises(ValueError) as caught:
                tool.binding.check(self.b, SHA, self.engine)
            self.assertEqual(str(caught.exception), tool.binding.CONFLICT)
        self.assertEqual(self.snapshot(), before)

        # Same owner and group/other read+execute only: owned_id passes, but
        # the catalog's own 0o077 guard rejects read and write commands.
        original = self.store.stat().st_mode & 0o777
        os.chmod(self.store, 0o755)
        try:
            for action in (("fetch", SHARE), ("withdraw", "alice", SHARE)):
                with self.assertRaises(ValueError) as caught:
                    tool.main([self.store, *action])
                self.assertEqual(str(caught.exception), tool.CONFLICT)
        finally:
            os.chmod(self.store, original)
        self.assertEqual(self.snapshot(), before)

        # Same owner and group-write on the binding store is rejected by owned_id.
        original = store.stat().st_mode & 0o777
        os.chmod(store, 0o770)
        try:
            with self.assertRaises(ValueError) as caught:
                tool.binding.check(self.b, SHA, self.engine)
            self.assertEqual(str(caught.exception), tool.binding.CONFLICT)
        finally:
            os.chmod(store, original)
        self.assertEqual(self.snapshot(), before)

        # Restored private modes and ownership still work as the control.
        self.assertTrue(tool.binding.check(self.b, SHA, self.engine)["bound"])
        self.assertEqual(self.call("fetch", SHARE), RAW)

    def test_conflicts_and_tampered_storage_are_preserved(self):
        self.call("submit", "alice", SHA, data=RAW)
        path = self.store / "catalog"
        original = path.read_bytes()
        self.call("init", reject=True)
        other = self.store / "unrelated"
        other.write_bytes(b"keep")
        self.call("withdraw", "alice", SHARE, reject=True)
        self.assertEqual(other.read_bytes(), b"keep")
        self.assertEqual(path.read_bytes(), original)
        other.unlink()
        os.link(path, self.store.parent / "alias")
        self.call("withdraw", "alice", SHARE, reject=True)
        (self.store.parent / "alias").unlink()
        damaged = original[:-1] + b"!"
        path.write_bytes(damaged)
        self.call("fetch", SHARE, reject=True)
        self.call("withdraw", "alice", SHARE, reject=True)
        self.assertEqual(path.read_bytes(), damaged)


class PrivateCreationTest(unittest.TestCase):
    def test_denied_private_acl_leaves_no_directory(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "unused"
            with patch.object(tool.binding, "check_creation_access",
                              side_effect=tool.author.Invalid("denied")):
                with self.assertRaisesRegex(ValueError, "private catalog"):
                    tool.main([path, "init"])
            self.assertFalse(path.exists())


if __name__ == "__main__":
    unittest.main()
