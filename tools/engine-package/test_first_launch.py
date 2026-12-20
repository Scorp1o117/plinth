"""Synthetic binding fixtures. The Rust test owns the sole fake child process."""

from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
from importlib import import_module
from pathlib import Path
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

    def test_tampered_stored_package(self):
        token = self.request()
        with binding.database(binding.location(self.profile), "import") as conn:
            conn.execute("UPDATE packages SET raw=?", (RAW + b" ",))
        self.assertRaisesRegex(author.Invalid, "digest mismatch", self.start, token)
        self.assertEqual(self.starts, [])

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
