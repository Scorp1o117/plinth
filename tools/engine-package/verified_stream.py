"""Linux or Windows: python3 -IBS verified_stream.py -v with rustc on PATH.

Use the real binding gate and a simulated registry slot. Only the fixed Rust
test peer runs. Its four-byte fixture check does not freeze a file's contents.
"""

from hashlib import sha256
from importlib import import_module
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from threading import Lock
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
fixture = import_module("engine-package.test_first_launch")
binding = fixture.binding


class VerifiedStream(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        build = tempfile.TemporaryDirectory()
        cls.addClassCleanup(build.cleanup)
        cls.peer = Path(build.name) / ("consumer.exe" if os.name == "nt" else "consumer")
        subprocess.run(["rustc", "--edition=2021", str(HERE / "verified_stream.rs"),
                        "-o", str(cls.peer)], check=True, timeout=60)

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.file = self.root / "inert"
        self.file.write_bytes(b"data")
        fixture.bind(self.root, self.file)
        self.args = self.root, fixture.DIGEST, self.file
        self.host = fixture.launch.FirstLaunch()
        self.slot = Lock()
        # As with RunnerToken, a replacement runner may repeat a generation.
        self.current = (fixture.DEFINITION.decode(), 7, 1)
        self.borrowed = []
        self.accepted = []

    def request(self):
        with self.slot:
            view = self.host.request(*self.args, fixture.author.encode(self.current))
            return (view["start_confirmation"], view["instance_sha256"],
                    view["local"]["identity"][:2])

    def confirm(self, ticket, before_read=None, *, stall=False):
        token, expected, identity = ticket
        with self.slot:
            current = fixture.author.encode(self.current)
            with patch.object(binding, "fingerprint", wraps=binding.fingerprint) as fingerprint, \
                    self.host.confirm(token, *self.args, current) as stream:
                # Observe the final hash reader independently of the yielded
                # stream. A path reopened inside confirm would fool an inode check.
                verified = fingerprint.call_args.args[0][1]
                self.borrowed.append(stream)
                if before_read:
                    before_read()
                self.assertEqual(os.lseek(verified.fileno(), 0, os.SEEK_CUR), 0)
                command = [str(self.peer), sha256(current).hexdigest()]
                if stall:
                    with subprocess.Popen([*command, "--stall"], stdin=stream,
                                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as peer:
                        try:
                            peer.wait(timeout=3)
                        except subprocess.TimeoutExpired:
                            peer.kill()
                            output, _ = peer.communicate(timeout=5)
                            self.assertNotEqual(peer.returncode, 0)
                            self.assertEqual(output, f"{expected}\n".encode())
                            self.assertEqual(os.lseek(verified.fileno(), 0, os.SEEK_CUR), 4)
                            raise
                        self.fail("peer exited before the timeout")
                reply = subprocess.run(command, stdin=stream, capture_output=True,
                                       timeout=10, check=True)
                suffix = "" if os.name == "nt" else f" {identity[0]} {identity[1]}"
                self.assertEqual(reply.stdout, f"{expected}{suffix}\n".encode())
                # Even reopening the same inode would leave this cursor at zero.
                self.assertEqual(os.lseek(verified.fileno(), 0, os.SEEK_CUR), 4)
                self.assertTrue(self.slot.locked() and binding._store_lock.locked())
                self.accepted.append(self.current)

    def test_unchanged_file_uses_the_same_open_description(self):
        ticket = self.request()
        self.assertEqual(self.borrowed, [])
        self.confirm(ticket)
        self.assertTrue(self.borrowed[0].closed)
        self.assertEqual(self.accepted, [self.current])

    def test_swap_after_check_keeps_the_borrowed_object(self):
        ticket = self.request()

        def replace():
            other = self.root / "replacement"
            other.write_bytes(b"swap")
            if os.name == "nt":
                with self.assertRaises(PermissionError):
                    other.replace(self.file)
            else:
                other.replace(self.file)

        self.confirm(ticket, replace)
        if os.name == "nt":
            self.assertEqual(self.file.read_bytes(), b"data")
            (self.root / "replacement").replace(self.file)
        self.assertEqual(self.file.read_bytes(), b"swap")
        self.assertTrue(self.borrowed[0].closed)
        self.assertRaises(fixture.author.Invalid, self.confirm, ticket)
        self.assertEqual(self.accepted, [self.current])

    if os.name == "nt":
        def test_timeout_reaps_peer_and_consumes_confirmation(self):
            ticket = self.request()
            with self.assertRaises(subprocess.TimeoutExpired) as failure:
                self.confirm(ticket, stall=True)
            self.assertEqual(failure.exception.timeout, 3)
            self.assertEqual(self.accepted, [])
            self.assertTrue(self.borrowed[0].closed)
            self.assertFalse(self.slot.locked() or binding._store_lock.locked())
            self.assertRaisesRegex(fixture.author.Invalid, "confirm this start", self.confirm, ticket)
            self.file.unlink()  # No inherited file handle remains open.

    def test_changed_definition_runner_or_generation_never_reaches_peer(self):
        original = self.current
        for changed in (("other", 7, 1), (original[0], 8, 1), (original[0], 7, 2)):
            ticket = self.request()
            with self.slot:
                self.current = changed
            self.assertRaisesRegex(fixture.author.Invalid, "instance changed", self.confirm, ticket)
            with self.slot:
                self.current = original
            self.assertRaises(fixture.author.Invalid, self.confirm, ticket)
        self.assertEqual(self.borrowed, [])

    def test_failure_releases_locks_and_consumes_confirmation(self):
        ticket = self.request()

        def revoke():
            return subprocess.run([sys.executable, "-IBS", str(fixture.HERE / "binding.py"),
                                   "revoke", str(self.root), fixture.DIGEST, "--confirm"],
                                  stdin=subprocess.DEVNULL, capture_output=True, timeout=15)

        def edit():
            self.assertFalse(self.slot.acquire(blocking=False))
            blocked = revoke()
            self.assertEqual(blocked.returncode, 1)
            self.assertIn(b"check the local file", blocked.stderr)
            with self.file.open("r+b") as writer:
                writer.write(b"edit")

        with self.assertRaises(subprocess.CalledProcessError) as failure:
            self.confirm(ticket, edit)
        self.assertIn(b"unexpected fixture", failure.exception.stderr)
        self.assertEqual(self.accepted, [])
        self.assertTrue(self.borrowed[0].closed)
        self.assertFalse(self.slot.locked() or binding._store_lock.locked())
        self.assertRaisesRegex(fixture.author.Invalid, "confirm this start", self.confirm, ticket)
        self.assertEqual(revoke().returncode, 0)


if __name__ == "__main__":
    unittest.main()
