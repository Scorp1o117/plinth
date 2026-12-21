"""Synthetic binding fixtures. The Rust test owns the sole fake child process."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from hashlib import sha256
from importlib import import_module
from pathlib import Path
from threading import Event
from unittest.mock import patch
import os
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
launch = import_module(HERE.name + ".first_launch")
author, binding = launch.author, launch.binding
RAW = (HERE / "firefly.json").read_bytes()
DIGEST = sha256(RAW).hexdigest()
DEFINITION = b'{"alias":"custom","model":"sample.gguf"}'


def bind(profile, engine, raw=RAW):
    digest = sha256(raw).hexdigest()
    args = profile, raw, digest, engine
    confirmation = binding.plan(*args)["confirmation"]
    binding.bind(*args, confirmation)
    return confirmation


class FirstLaunchTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.profile = Path(temp.name)
        self.file = self.profile / "inert"
        self.file.write_bytes(b"data")
        self.import_token = bind(self.profile, self.file)
        self.host = launch.FirstLaunch()
        self.args = self.profile, DIGEST, self.file, DEFINITION
        self.starts = []

    def request(self):
        return self.host.request(*self.args)["start_confirmation"]

    def start(self, token, *args):
        with self.host.confirm(token, *(args or self.args)):
            self.starts.append("start")

    def test_only_explicit_current_confirmation_once(self):
        self.assertRaises(author.Invalid, self.start, self.import_token)
        first = self.request()
        for wrong in (None, "", first, self.import_token):
            token = self.request()
            self.assertRaises(author.Invalid, self.start, wrong)
            self.assertRaises(author.Invalid, self.start, token)
        view = self.host.request(*self.args)
        self.assertEqual((view["trust"], view["support"]), ("external", "unknown"))
        self.assertEqual(self.starts, [])
        self.start(view["start_confirmation"])
        self.assertRaises(author.Invalid, self.start, view["start_confirmation"])
        self.assertEqual(self.starts, ["start"])
        self.assertEqual(binding.check(*self.args[:3])["trust"], "external")

    def test_changed_file_and_same_bytes_replacement(self):
        token = self.request()
        old = self.file.stat()
        self.file.write_bytes(b"edit")
        os.utime(self.file, ns=(old.st_atime_ns, old.st_mtime_ns))
        self.assertRaises(author.Invalid, self.start, token)
        binding.revoke(self.profile, DIGEST)
        bind(self.profile, self.file)
        token = self.request()
        other = self.profile / "other"
        other.write_bytes(self.file.read_bytes())
        other.replace(self.file)
        self.assertRaises(author.Invalid, self.start, token)
        self.assertEqual(self.starts, [])

    def test_equal_length_edit_at_handoff(self):
        token = self.request()
        snapshot = launch._snapshot
        stamp = binding.stamp
        # The binding records fstat. Windows path and handle ctime can differ.
        with self.file.open("rb") as stream:
            original = os.fstat(stream.fileno())

        def coarse_stamp(info):
            # Even unchanged metadata must not substitute for a content check.
            return stamp(original if os.path.samestat(info, original) else info)

        def edit(*args):
            result = snapshot(*args)
            old = self.file.stat()
            self.file.write_bytes(b"edit")
            os.utime(self.file, ns=(old.st_atime_ns, old.st_mtime_ns))
            return result

        with patch.object(launch, "_snapshot", edit), patch.object(binding, "stamp", coarse_stamp):
            self.assertRaisesRegex(author.Invalid, "engine changed before handoff", self.start, token)
        self.assertEqual(self.file.read_bytes(), b"edit")
        self.assertEqual(self.starts, [])
        self.assertRaises(author.Invalid, self.start, token)

    @unittest.skipUnless(os.name == "posix", "replace an open file")
    def test_identical_path_replacement_at_handoff(self):
        token = self.request()
        other = self.profile / "replacement"
        other.write_bytes(self.file.read_bytes())
        snapshot = launch._snapshot

        def replace(*args):
            result = snapshot(*args)
            other.replace(self.file)
            return result

        with patch.object(launch, "_snapshot", replace):
            self.assertRaises(author.Invalid, self.start, token)
        self.assertEqual(self.starts, [])

    def test_pinned_handoff_after_revocation_and_rebind(self):
        def handoff(token):
            with self.host.confirm(token, *self.args) as stream:
                self.starts.append(stream)
                self.assertTrue(binding._store_lock.locked())
                self.assertFalse(stream.writable())
                self.assertTrue(os.path.samestat(os.fstat(stream.fileno()), self.file.stat()))
                self.assertEqual(stream.read(), b"data")

        revoked = self.request()
        binding.revoke(self.profile, DIGEST)
        self.assertRaisesRegex(author.Invalid, "no active binding", handoff, revoked)
        bind(self.profile, self.file)
        stale = self.request()
        binding.revoke(self.profile, DIGEST)
        bind(self.profile, self.file)
        self.assertRaises(author.Invalid, handoff, stale)
        self.assertEqual(self.starts, [])
        fresh = self.request()
        handoff(fresh)
        self.assertRaises(author.Invalid, handoff, fresh)
        self.assertEqual(len(self.starts), 1)
        self.assertTrue(self.starts[0].closed)

    def test_failed_handoff_keeps_the_verified_stream_and_binding(self):
        token = self.request()

        def revoke():
            return subprocess.run([sys.executable, "-IBS", str(HERE / "binding.py"),
                                   "revoke", str(self.profile), DIGEST, "--confirm"],
                                  stdin=subprocess.DEVNULL, capture_output=True, timeout=15)

        with patch.object(binding, "fingerprint", wraps=binding.fingerprint) as fingerprint:
            with self.assertRaisesRegex(RuntimeError, "simulated failure"):
                with self.host.confirm(token, *self.args) as stream:
                    # Reopening the same inode would pass a file identity check.
                    selection = fingerprint.call_args.args[0]
                    self.assertIs(stream, selection[1])
                    self.assertTrue(binding._store_lock.locked())
                    blocked = revoke()
                    self.assertEqual(blocked.returncode, 1)
                    self.assertIn(b"check the local file and private profile", blocked.stderr)
                    self.assertEqual(stream.read(), b"data")
                    raise RuntimeError("simulated failure")
        self.assertTrue(stream.closed)
        self.assertFalse(binding._store_lock.locked())
        self.assertRaisesRegex(author.Invalid, "confirm this start", self.start, token)
        self.assertEqual(revoke().returncode, 0)

    @unittest.skipUnless(os.name == "posix", "replace an open file")
    def test_borrowed_file_survives_path_swap_and_closes_on_error(self):
        token = self.request()
        other = self.profile / "replacement"
        other.write_bytes(b"edit")
        with self.assertRaisesRegex(RuntimeError, "fake failure"):
            with self.host.confirm(token, *self.args) as stream:
                other.replace(self.file)
                self.assertEqual(stream.read(), b"data")
                self.assertEqual(self.file.read_bytes(), b"edit")
                raise RuntimeError("fake failure")
        self.assertTrue(stream.closed)
        self.assertRaises(author.Invalid, self.start, token)
        binding.revoke(self.profile, DIGEST)

    def test_other_valid_digest_profile_or_instance(self):
        raw = RAW + b" "
        bind(self.profile, self.file, raw)
        other = self.profile / "second"
        other.mkdir()
        bind(other, self.file)
        for change in [(0, other), (1, sha256(raw).hexdigest()), (3, DEFINITION + b" ")]:
            args = list(self.args)
            args[change[0]] = change[1]
            self.assertRaises(author.Invalid, self.start, self.request(), *args)
        self.assertEqual(self.starts, [])

    def test_two_profiles_unbind_keeps_other_files_and_invalidates_old_ticket(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            profile_a, profile_b = root / "config-a", root / "config-b"
            profile_a.mkdir()
            profile_b.mkdir()
            self.assertEqual(list(profile_a.iterdir()), [])
            self.assertEqual(list(profile_b.iterdir()), [])
            file_a, file_b = root / "inert-a", root / "inert-b"
            bytes_a, bytes_b = b"inert A, never run", b"inert B, never run"
            file_a.write_bytes(bytes_a)
            file_b.write_bytes(bytes_b)
            info_a, info_b = file_a.stat(), file_b.stat()

            bind(profile_a, file_a)
            bind(profile_b, file_b)
            self.assertTrue(binding.check(profile_a, DIGEST, file_a)["bound"])
            self.assertTrue(binding.check(profile_b, DIGEST, file_b)["bound"])
            # Each profile binds the same public package to its own inert file.
            self.assertRaisesRegex(author.Invalid, "binding changed or stale",
                                   binding.check, profile_a, DIGEST, file_b)
            self.assertRaisesRegex(author.Invalid, "binding changed or stale",
                                   binding.check, profile_b, DIGEST, file_a)
            args_a = profile_a, DIGEST, file_a, DEFINITION
            args_b = profile_b, DIGEST, file_b, DEFINITION
            host_a = launch.FirstLaunch()
            ticket_a = host_a.request(*args_a)["start_confirmation"]
            host_b = launch.FirstLaunch()
            ticket_b = host_b.request(*args_b)["start_confirmation"]
            stale = launch.FirstLaunch()
            stale_ticket = stale.request(*args_a)["start_confirmation"]

            # revoke is an unbind of one profile only: retain stored public
            # bytes, the other profile and both original inert files.
            self.assertFalse(binding.revoke(profile_a, DIGEST)["bound"])
            self.assertRaisesRegex(author.Invalid, "no active binding",
                                   binding.check, profile_a, DIGEST, file_a)
            self.assertTrue(binding.check(profile_b, DIGEST, file_b)["bound"])
            with binding.database(binding.location(profile_a), "check") as db:
                self.assertEqual(db.execute("SELECT raw, binding FROM packages").fetchall(),
                                 [(RAW, None)])
            with binding.database(binding.location(profile_b), "check") as db:
                rows = db.execute("SELECT raw, binding FROM packages").fetchall()
            self.assertEqual([row[0] for row in rows], [RAW])
            self.assertIsNotNone(rows[0][1])
            self.assertEqual(file_a.read_bytes(), bytes_a)
            self.assertEqual(file_b.read_bytes(), bytes_b)
            self.assertEqual((file_a.stat().st_dev, file_a.stat().st_ino,
                              file_a.stat().st_size, file_a.stat().st_mtime_ns),
                             (info_a.st_dev, info_a.st_ino, info_a.st_size,
                              info_a.st_mtime_ns))
            self.assertEqual((file_b.stat().st_dev, file_b.stat().st_ino,
                              file_b.stat().st_size, file_b.stat().st_mtime_ns),
                             (info_b.st_dev, info_b.st_ino, info_b.st_size,
                              info_b.st_mtime_ns))

            # A pending start ticket is an authorization for one host session,
            # separate from the binding: revoke rejects it, and an identical
            # rebind cannot revive the old ticket.
            starts = []
            with self.assertRaisesRegex(author.Invalid, "no active binding"):
                with host_a.confirm(ticket_a, *args_a):
                    starts.append("revoked")
            bind(profile_a, file_a)
            with self.assertRaisesRegex(author.Invalid,
                                        "selection or instance changed; request a new start"):
                with stale.confirm(stale_ticket, *args_a):
                    starts.append("stale")
            # The other profile's binding, file and pending ticket are intact.
            with host_b.confirm(ticket_b, *args_b) as stream:
                self.assertEqual(stream.read(), bytes_b)
                starts.append("other")
            with self.assertRaisesRegex(author.Invalid, "confirm this start"):
                with host_b.confirm(ticket_b, *args_b):
                    starts.append("reused")
            self.assertEqual(starts, ["other"])
            self.assertTrue(binding.check(profile_b, DIGEST, file_b)["bound"])
            self.assertEqual(file_a.read_bytes(), bytes_a)
            self.assertEqual(file_b.read_bytes(), bytes_b)

    def test_tampered_stored_package(self):
        token = self.request()
        with binding.database(binding.location(self.profile), "import") as conn:
            conn.execute("UPDATE packages SET raw=?", (RAW + b" ",))
        self.assertRaisesRegex(author.Invalid, "digest mismatch", self.start, token)
        self.assertEqual(self.starts, [])

    def check_cleanup(self, action):
        # Two independent host sessions, one process and one SQLite file.
        earlier = launch.FirstLaunch()
        if action != "request":
            previous = earlier.request(*self.args)["start_confirmation"]
        token = self.request()
        closing, resume, ended = Event(), Event(), Event()
        snapshot, transaction = launch._snapshot, binding.transaction

        @contextmanager
        def track_transaction(*args, **kwargs):
            try:
                with transaction(*args, **kwargs) as conn:
                    yield conn
            finally:
                ended.set()

        def pause_close():
            # LIFO: immediately before the separate header descriptor closes.
            closing.set()
            self.assertTrue(resume.wait(15))

        def track_snapshot(view, definition, files):
            result = snapshot(view, definition, files)
            files.callback(pause_close)
            return result

        def first():
            if action == "request":
                earlier.request(*self.args)
            elif action == "confirm":
                with earlier.confirm(previous, *self.args):
                    pass
            else:
                with self.assertRaisesRegex(RuntimeError, "fake failure"):
                    with earlier.confirm(previous, *self.args):
                        raise RuntimeError("fake failure")

        def revoke():
            return subprocess.run([sys.executable, "-IBS", str(HERE / "binding.py"),
                                   "revoke", str(self.profile), DIGEST, "--confirm"],
                                  capture_output=True, timeout=15)

        with ThreadPoolExecutor(1) as pool:
            try:
                with patch.object(launch, "_snapshot", track_snapshot), \
                        patch.object(binding, "transaction", track_transaction):
                    prior = pool.submit(first)
                    self.assertTrue(closing.wait(10))
                self.assertTrue(ended.is_set(), "transaction must end before descriptor close")
                # If the lock was released early, force the dangerous ordering:
                # let the next reader enter before the old descriptor closes.
                serialized = binding._store_lock.locked()
                if serialized:
                    resume.set()
                    prior.result(timeout=10)
                with self.host.confirm(token, *self.args):
                    resume.set()
                    prior.result(timeout=10)
                    blocked = revoke()
                    self.assertEqual(blocked.returncode, 1, "revoked during handoff")
                    self.assertIn(b"check the local file and private profile", blocked.stderr)
                    self.assertTrue(serialized)
            finally:
                resume.set()
        self.assertTrue(binding.check(*self.args[:3])["bound"])
        self.assertEqual(revoke().returncode, 0)
        self.assertRaisesRegex(author.Invalid, "no active binding", self.request)

    @unittest.skipUnless(os.name == "posix", "POSIX process-scoped record locks")
    def test_request_cleanup_preserves_next_handoff(self):
        self.check_cleanup("request")

    @unittest.skipUnless(os.name == "posix", "POSIX process-scoped record locks")
    def test_confirmation_cleanup_preserves_next_handoff(self):
        self.check_cleanup("confirm")

    @unittest.skipUnless(os.name == "posix", "POSIX process-scoped record locks")
    def test_failed_confirmation_cleanup_preserves_next_handoff(self):
        self.check_cleanup("exception")

    def test_direct_revocation_before_confirmation(self):
        token = self.request()
        # A separate CLI process commits the revocation on its own connection.
        # Do not request again before confirming: that would clear the pending token.
        subprocess.run([sys.executable, "-IBS", str(HERE / "binding.py"), "revoke",
                        str(self.profile), DIGEST, "--confirm"], check=True,
                       stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
        self.assertRaisesRegex(author.Invalid, "no active binding", self.start, token)
        self.assertEqual(self.starts, [])

        self.assertEqual(bind(self.profile, self.file), self.import_token)
        self.assertRaises(author.Invalid, self.start, token)
        self.assertEqual(self.starts, [])

        # Count authorized handoffs only. No engine process runs in this test.
        fresh = self.request()
        self.assertNotEqual(fresh, token)
        self.start(fresh)
        self.assertRaises(author.Invalid, self.start, fresh)
        self.assertEqual(self.starts, ["start"])

    def test_revocation_and_identical_rebind(self):
        token = self.request()
        binding.revoke(self.profile, DIGEST)
        self.assertRaises(author.Invalid, self.request)
        self.assertRaises(author.Invalid, self.start, token)
        bind(self.profile, self.file)
        token = self.request()
        binding.revoke(self.profile, DIGEST)
        bind(self.profile, self.file)
        self.assertRaises(author.Invalid, self.start, token)
        self.assertEqual(self.starts, [])

    def test_racing_confirmations_and_failed_handoff(self):
        token = self.request()
        with ThreadPoolExecutor(2) as pool:
            attempts = [pool.submit(self.start, token) for _ in range(2)]
        self.assertEqual(sum(isinstance(f.exception(), author.Invalid) for f in attempts), 1)
        self.assertEqual(self.starts, ["start"])
        token = self.request()
        with self.assertRaises(RuntimeError):
            with self.host.confirm(token, *self.args):
                raise RuntimeError("fake start failed")
        self.assertRaises(author.Invalid, self.start, token)


def registry_fixture():
    # Private test pipe only. The host binds a copy of Cargo's trusted fake,
    # never the package executable. No process or command originates here.
    root = Path(sys.argv[2])
    engine = root / "plinth_fake_engine"
    bind(root, engine)
    host = launch.FirstLaunch()
    args = root, DIGEST, engine
    request = host.request(*args, sys.stdin.buffer.readline().rstrip(b"\n"))
    print(request["start_confirmation"], flush=True)
    token = sys.stdin.buffer.readline().strip().decode("ascii")
    with host.confirm(token, *args, sys.stdin.buffer.readline().rstrip(b"\n")):
        print("start", flush=True)
        if sys.stdin.buffer.readline() != b"published\n":
            raise RuntimeError("handoff failed")


if __name__ == "__main__":
    if sys.argv[1:2] == ["--registry-fixture"]:
        registry_fixture()
    else:
        unittest.main()
