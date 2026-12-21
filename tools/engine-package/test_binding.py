"""Exercise the offline CLI using only synthetic files and private profiles."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from hashlib import sha256
from importlib import import_module
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
RAW = (HERE / "firefly.json").read_bytes()
DB = "engine-bindings-v1.sqlite3"
STORE = ".plinth-engine-bindings-v1"
DATABASE = Path(STORE) / DB


def digest(raw):
    return sha256(raw).hexdigest()


class BindingTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        self.a, self.b = root / "first", root / "second"
        self.a.mkdir()
        self.b.mkdir()
        self.file = root / "PRIVATE engine"
        self.file.write_bytes(b"synthetic file, never run")

    def cli(self, action, *args, profile=None, raw=RAW, expected=None, reject=False):
        command = [sys.executable, "-IBS", str(HERE / "binding.py"), action,
                   str(profile or self.a), expected or digest(raw), *map(str, args)]
        result = subprocess.run(command, input=raw, capture_output=True, check=False)
        if reject:
            self.assertEqual(result.returncode, 1)
            self.assertEqual(result.stdout, b"")
            self.assertNotIn(b"PRIVATE", result.stderr)
            self.assertNotIn(b"Traceback", result.stderr)
            return
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def bind(self, raw=RAW, profile=None):
        token = self.cli("preview", self.file, raw=raw, profile=profile)["confirmation"]
        self.assertTrue(self.cli("import", self.file, "--confirm", token,
                                 raw=raw, profile=profile)["bound"])

    def test_import_preserves_selected_journal(self):
        self.file = self.a / (DB + "-journal")
        self.file.write_bytes(b"selected synthetic engine")
        self.bind()
        self.assertTrue(self.file.exists(), "import deleted the selected file")
        self.assertEqual(self.file.read_bytes(), b"selected synthetic engine")
        self.assertTrue(self.cli("check", self.file)["bound"])

    def test_revoke_preserves_unrelated_journal(self):
        self.bind()
        unrelated = self.a / (DB + "-journal")
        unrelated.write_bytes(b"unrelated file")
        self.cli("revoke", "--confirm")
        self.assertTrue(unrelated.exists(), "revoke deleted the unrelated file")
        self.assertEqual(unrelated.read_bytes(), b"unrelated file")
        self.cli("check", self.file, reject=True)

    def test_outer_files_and_links_untouched(self):
        expected = {}
        for suffix in ("-journal", "-wal", "-shm", "-other"):
            path = self.a / (DB + suffix)
            path.write_bytes(suffix.encode())
            expected[path] = (path.stat().st_ino, path.read_bytes())
        link = self.a / "owner"
        os.link(self.file, link)
        self.bind()
        self.assertTrue(self.cli("check", self.file)["bound"])
        self.cli("revoke", "--confirm")
        self.cli("check", self.file, reject=True)
        for path, original in expected.items():
            self.assertEqual((path.stat().st_ino, path.read_bytes()), original)
        self.assertTrue(link.samefile(self.file))

    def conflict(self):
        # Both writes would otherwise succeed. Never open the suspect DB in
        # the test while the conflicting entry is present.
        other = RAW + b" "
        token = self.cli("preview", self.file, raw=other)["confirmation"]
        self.cli("import", self.file, "--confirm", token, raw=other, reject=True)
        self.cli("revoke", "--confirm", reject=True)
        self.cli("check", self.file, reject=True)

    def intact(self):
        self.assertTrue(self.cli("check", self.file)["bound"])
        self.cli("check", self.file, raw=RAW + b" ", reject=True)

    def test_store_conflicts_preserve_bytes_and_binding(self):
        self.bind()
        store = self.a / STORE
        db = self.a / DATABASE
        before = db.read_bytes()
        for name in (DB + "-journal", DB + "-wal", DB + "-shm", "unrelated"):
            with self.subTest(name=name):
                path = store / name
                path.write_bytes(b"unrelated contents")
                original = path.stat().st_ino
                self.conflict()
                self.assertEqual(path.read_bytes(), b"unrelated contents")
                self.assertEqual(path.stat().st_ino, original)
                self.assertEqual(db.read_bytes(), before)
                path.rename(self.b / name)
                self.intact()

    def test_replaced_database_marker_or_legacy_file(self):
        self.bind()
        for path in (self.a / DB, self.a / DATABASE, self.a / STORE / "owner"):
            with self.subTest(path=path):
                saved = self.b / "saved"
                if path.exists():
                    path.rename(saved)
                # Even an exact DB copy has no right to inherit the binding.
                payload = saved.read_bytes() if path.name == DB and saved.exists() else b"foreign"
                path.write_bytes(payload)
                self.conflict()
                self.assertEqual(path.read_bytes(), payload)
                path.unlink()
                if saved.exists():
                    saved.rename(path)
                self.intact()

    def test_linked_storage_and_auxiliary_files(self):
        self.bind()
        store = self.a / STORE
        db = self.a / DATABASE
        contents = db.read_bytes()
        for path in (store / (DB + "-journal"), store / (DB + "-wal"),
                     store / (DB + "-shm"), db, store / "owner", store):
            with self.subTest(name=path.name):
                saved = self.b / "saved"
                if path.exists():
                    path.rename(saved)
                target = saved if saved.exists() else self.file
                try:
                    path.symlink_to(target, target_is_directory=target.is_dir())
                except OSError:
                    self.skipTest("cannot create a symbolic link on this host")
                self.conflict()
                self.assertTrue(path.is_symlink() and path.samefile(target))
                self.assertEqual(self.file.read_bytes(), b"synthetic file, never run")
                path.unlink()
                if saved.exists():
                    saved.rename(path)
                self.assertEqual(db.read_bytes(), contents)
                self.intact()
        os.link(db, self.b / "alias")
        self.conflict()
        self.assertEqual((self.b / "alias").read_bytes(), contents)
        (self.b / "alias").unlink()
        self.intact()

    def test_retry_after_initialization_failure(self):
        with patch.object(sys, "path", [str(HERE.parent), *sys.path]):
            tool = import_module(HERE.name + ".binding")
        db = tool.location(self.a)
        args = (self.a, RAW, digest(RAW), self.file)
        token = tool.plan(*args)["confirmation"]
        original = os.open

        def deny(path, flags, *rest):
            if Path(path).name == DB and flags & os.O_CREAT:
                raise PermissionError("simulated denial")
            return original(path, flags, *rest)

        with patch.object(os, "open", deny):
            for _ in range(2):
                with self.assertRaisesRegex(tool.author.Invalid, "retry with write access"):
                    tool.bind(*args, token)
                self.assertEqual(list(self.a.iterdir()), [])
        with self.assertRaisesRegex(RuntimeError, "before commit"):
            with tool.database(db, "import"):
                raise RuntimeError("before commit")
        self.assertEqual(list(self.a.iterdir()), [])
        self.assertTrue(tool.bind(*args, token)["bound"])
        self.assertTrue(tool.check(self.a, digest(RAW), self.file)["bound"])
        self.assertFalse(tool.revoke(self.a, digest(RAW))["bound"])
        self.assertEqual(self.file.read_bytes(), b"synthetic file, never run")

    def test_unexpected_staging_entry_is_preserved(self):
        with patch.object(sys, "path", [str(HERE.parent), *sys.path]):
            tool = import_module(HERE.name + ".binding")
        db = tool.location(self.a)
        with self.assertRaises(tool.author.Invalid):
            with tool.database(db, "import"):
                stage, = self.a.iterdir()
                other = stage / "unrelated"
                other.write_bytes(b"keep")
        self.assertFalse(db.parent.exists())
        snapshot = {p: p.read_bytes() for p in stage.iterdir()}
        self.assertEqual(snapshot[other], b"keep")
        self.bind()
        self.cli("revoke", "--confirm")
        self.assertEqual({p: p.read_bytes() for p in stage.iterdir()}, snapshot)

    def test_publish_preserves_concurrent_directory(self):
        with patch.object(sys, "path", [str(HERE.parent), *sys.path]):
            tool = import_module(HERE.name + ".binding")
        for profile, populated in ((self.a, False), (self.b, True)):
            db = tool.location(profile)
            with self.assertRaises(tool.author.Invalid):
                with tool.database(db, "import"):
                    db.parent.mkdir()
                    original = db.parent.stat().st_ino
                    if populated:
                        db.write_bytes(b"other database")
            self.assertEqual(db.parent.stat().st_ino, original)
            # location() resolves the profile, including Windows short names.
            self.assertEqual(list(profile.resolve(strict=True).iterdir()), [db.parent])
            self.assertEqual(list(db.parent.iterdir()), [db] if populated else [])
            if populated:
                self.assertEqual(db.read_bytes(), b"other database")

    def test_failed_first_transaction_allows_successor(self):
        with patch.object(sys, "path", [str(HERE.parent), *sys.path]):
            tool = import_module(HERE.name + ".binding")
        db = tool.location(self.a)
        args = (self.a, RAW, digest(RAW), self.file)
        token = tool.plan(*args)["confirmation"]
        with ThreadPoolExecutor(1) as pool:
            with self.assertRaisesRegex(RuntimeError, "abort"):
                with tool.database(db, "import"):
                    successor = pool.submit(tool.bind, *args, token)
                    raise RuntimeError("abort")
            self.assertTrue(successor.result()["bound"])
        self.intact()

    def test_concurrent_confirmation_and_rollback(self):
        token = self.cli("preview", self.file)["confirmation"]
        command = [sys.executable, "-IBS", str(HERE / "binding.py"), "import",
                   str(self.a), digest(RAW), str(self.file), "--confirm", token]
        with ThreadPoolExecutor(2) as pool:
            results = list(pool.map(lambda _: subprocess.run(
                command, input=RAW, capture_output=True, check=False).returncode, range(2)))
        self.assertEqual(sorted(results), [0, 1])
        self.intact()
        with closing(sqlite3.connect(self.a / DATABASE)) as db:
            db.execute("BEGIN IMMEDIATE")
            db.execute("UPDATE packages SET binding=NULL")
            journal = self.a / STORE / (DB + "-journal")
            before = journal.read_bytes()
            self.conflict()
            self.assertEqual(journal.read_bytes(), before)
            db.rollback()
        self.intact()

    def test_same_process_writers_and_failed_update(self):
        with patch.object(sys, "path", [str(HERE.parent), *sys.path]):
            tool = import_module(HERE.name + ".binding")

        def save(raw):
            token = tool.plan(self.a, raw, digest(raw), self.file)["confirmation"]
            return tool.bind(self.a, raw, digest(raw), self.file, token)["bound"]

        packages = [RAW, RAW + b" "]
        with ThreadPoolExecutor(2) as pool:
            self.assertEqual(list(pool.map(save, packages)), [True, True])
        with self.assertRaisesRegex(RuntimeError, "simulated"):
            with tool.database(tool.location(self.a), "revoke") as conn:
                conn.execute("UPDATE packages SET binding=NULL")
                raise RuntimeError("simulated failure before commit")
        for raw in packages:
            self.assertTrue(self.cli("check", self.file, raw=raw)["bound"])

    def test_unclaimed_or_partial_directory_is_never_adopted(self):
        store = self.a / STORE
        store.mkdir()
        token = self.cli("preview", self.file)["confirmation"]
        for name in (None, DB, "owner", DB + "-journal"):
            if name:
                (store / name).write_bytes(b"unclaimed")
            snapshot = {p: p.read_bytes() for p in store.iterdir()}
            self.cli("import", self.file, "--confirm", token, reject=True)
            self.cli("revoke", "--confirm", reject=True)
            self.assertEqual({p: p.read_bytes() for p in store.iterdir()}, snapshot)

    def test_interrupted_transaction_preserved_for_recovery(self):
        self.bind()
        # Simulate a process exiting without closing its write transaction.
        script = """
import os, sqlite3, sys
db = sqlite3.connect(sys.argv[1])
db.execute("BEGIN IMMEDIATE")
db.execute("UPDATE packages SET binding=NULL")
os._exit(23)
"""
        result = subprocess.run([sys.executable, "-IBS", "-c", script, str(self.a / DATABASE)],
                                capture_output=True, check=False)
        self.assertEqual(result.returncode, 23, result.stderr)
        store = self.a / STORE
        before = {p.name: p.read_bytes() for p in store.iterdir()}
        self.assertTrue(before[DB + "-journal"])
        self.conflict()
        self.assertEqual({p.name: p.read_bytes() for p in store.iterdir()}, before)
        # Only a separate disposable forensic copy is opened for recovery.
        shutil.copytree(store, self.b / STORE)
        with closing(sqlite3.connect(self.b / DATABASE)) as copy:
            self.assertEqual(copy.execute("SELECT raw, binding IS NOT NULL FROM packages").fetchall(),
                             [(RAW, 1)])

    def test_preview_cancel_and_changed_selection(self):
        view = self.cli("preview", self.file)
        self.assertEqual(view["trust"], "external")
        self.assertEqual(view["engine"], json.loads(RAW)["engine"])
        self.cli("import", self.file, reject=True)
        self.cli("import", self.file, "--confirm", "cancel", reject=True)
        args = (self.file, "--confirm", view["confirmation"])
        self.cli("import", *args, profile=self.b, reject=True)
        self.cli("import", *args, raw=RAW + b" ", reject=True)
        self.cli("import", *args, raw=RAW + b" ", expected=digest(RAW), reject=True)
        self.cli("preview", self.file, raw=RAW.replace(b"bin/firefly", b"../PRIVATE"), reject=True)
        self.file.write_bytes(b"changed")
        self.cli("import", *args, reject=True)
        self.cli("check", self.file, reject=True)
        self.assertEqual(list(self.a.iterdir()) + list(self.b.iterdir()), [])

    def test_same_name_versions_digests_and_profiles(self):
        other = RAW.replace(b"firefly-demo", b"another-id")
        newer = RAW.replace(b"1.0.0", b"1.0.1")
        for raw in (RAW, other, newer, RAW + b" "):
            self.bind(raw)
        self.cli("check", self.file, profile=self.b, reject=True)
        self.bind(profile=self.b)
        self.cli("revoke", "--confirm")
        self.cli("check", self.file, reject=True)
        self.assertTrue(self.cli("check", self.file, profile=self.b)["bound"])
        for raw in (other, newer, RAW + b" "):
            view = self.cli("check", self.file, raw=raw)
            self.assertEqual(view["version"], json.loads(raw)["version"])
            self.assertEqual(view["sha256"], digest(raw))
            self.assertEqual((view["trust"], view["support"]), ("external", "unknown"))

    def test_stable_rewrite_and_same_size_tampering(self):
        self.file.write_bytes(b"stable")
        original = self.file.stat()
        self.bind()
        self.assertTrue(self.cli("check", self.file)["bound"])
        self.file.write_bytes(b"change")
        os.utime(self.file, ns=(original.st_atime_ns, original.st_mtime_ns))
        self.assertEqual(self.file.stat().st_size, original.st_size)
        self.assertEqual(self.file.stat().st_mtime_ns, original.st_mtime_ns)
        self.cli("check", self.file, reject=True)
        self.cli("revoke", "--confirm")
        self.assertEqual(self.file.read_bytes(), b"change")

    def test_windows_selection_uses_common_fields_only_across_apis(self):
        with patch.object(sys, "path", [str(HERE.parent), *sys.path]):
            tool = import_module(HERE.name + ".binding")
        fields = dict(st_dev=1, st_ino=2, st_size=3, st_mtime_ns=4, st_ctime_ns=5,
                      st_birthtime_ns=6)
        path = SimpleNamespace(**fields)
        handle = SimpleNamespace(**dict(fields, st_ctime_ns=7))
        with patch.object(tool, "os", SimpleNamespace(name="nt")):
            self.assertEqual(tool.selection_stamp(path), tool.selection_stamp(handle))
            for key in ("st_dev", "st_ino", "st_size", "st_mtime_ns", "st_birthtime_ns"):
                changed = SimpleNamespace(**dict(fields, **{key: 8}))
                self.assertNotEqual(tool.selection_stamp(path), tool.selection_stamp(changed))
        with patch.object(tool, "os", SimpleNamespace(name="posix")):
            self.assertNotEqual(tool.selection_stamp(path), tool.selection_stamp(handle))

    def test_handle_change_during_hashing_is_rejected(self):
        with patch.object(sys, "path", [str(HERE.parent), *sys.path]):
            tool = import_module(HERE.name + ".binding")
        with self.file.open("rb") as stream:
            first = os.fstat(stream.fileno())
        changed = SimpleNamespace(st_dev=first.st_dev, st_ino=first.st_ino,
                                  st_size=first.st_size, st_mtime_ns=first.st_mtime_ns,
                                  st_ctime_ns=first.st_ctime_ns + 1)
        with patch.object(tool.os, "fstat", side_effect=[first, changed]):
            with self.assertRaisesRegex(tool.author.Invalid, "changed during hashing"):
                tool.reference(self.file)

    def test_replacement_revocation_and_rebind(self):
        self.bind()
        replacement = self.file.with_name("replacement")
        shutil.copy2(self.file, replacement)
        self.cli("check", replacement, reject=True)
        replacement.replace(self.file)
        self.cli("check", self.file, reject=True)
        token = self.cli("preview", self.file)["confirmation"]
        self.cli("import", self.file, "--confirm", token, reject=True)
        self.file.unlink()
        self.cli("check", self.file, reject=True)
        self.cli("revoke", "--confirm")
        with closing(sqlite3.connect(self.a / DATABASE)) as db:
            self.assertEqual(db.execute("SELECT raw, binding FROM packages").fetchone(),
                             (RAW, None))
        self.file.write_bytes(b"new build")
        self.bind()
        self.file.write_bytes(b"tampered")
        self.cli("check", self.file, reject=True)
        self.cli("revoke", "--confirm")
        self.assertEqual(self.file.read_bytes(), b"tampered")

    def test_profile_copy_and_corruption(self):
        self.bind()
        shutil.copytree(self.a / STORE, self.b / STORE)
        self.cli("check", self.file, profile=self.b, reject=True)
        with closing(sqlite3.connect(self.a / DATABASE)) as db, db:
            db.execute("UPDATE packages SET raw=?", (RAW + b" ",))
        self.cli("check", self.file, reject=True)
        self.cli("revoke", "--confirm")
        token = self.cli("preview", self.file)["confirmation"]
        self.cli("import", self.file, "--confirm", token, reject=True)

    def test_existing_profile_and_foreign_database(self):
        self.bind()
        before = (self.a / DATABASE).read_bytes()
        self.cli("preview", self.file)
        self.cli("import", self.file, "--confirm", "cancel", reject=True)
        self.assertEqual(before, (self.a / DATABASE).read_bytes())
        foreign = self.b / DB
        with closing(sqlite3.connect(foreign)) as db:
            db.execute("CREATE TABLE unrelated (id INTEGER)")
        before = foreign.read_bytes()
        token = self.cli("preview", self.file, profile=self.b)["confirmation"]
        self.cli("import", self.file, "--confirm", token, profile=self.b, reject=True)
        self.assertEqual(before, foreign.read_bytes())

    def test_link_substitution(self):
        self.bind()
        target = self.file.with_name("target")
        self.file.rename(target)
        try:
            self.file.symlink_to(target)
        except OSError:
            self.skipTest("cannot create a symbolic link on this host")
        self.cli("check", self.file, reject=True)
        self.cli("preview", self.file, reject=True)

    def test_export_keeps_only_public_fields(self):
        self.bind()
        draft = {"package": json.loads(RAW), "local": self.cli("preview", self.file)}
        exported = subprocess.check_output([sys.executable, "-IBS", str(HERE / "author.py"),
                                            "export"], input=json.dumps(draft).encode())
        self.assertEqual(exported, RAW)


if __name__ == "__main__":
    unittest.main()
