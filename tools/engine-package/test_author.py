"""Exercise the same stdin/stdout interface as an assistant or a human author."""

from hashlib import sha256
from importlib import import_module
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

TOOL = Path(__file__).with_name("author.py")


def call(mode, data=b"", *, invalid=False):
    raw = data if isinstance(data, bytes) else json.dumps(data).encode()
    result = subprocess.run([sys.executable, "-I", "-B", str(TOOL), mode],
                            input=raw, capture_output=True, check=False)
    if invalid:
        if (result.returncode != 2 or result.stdout or not result.stderr
                or b"PRIVATE" in result.stderr or b"Traceback" in result.stderr):
            raise AssertionError("unexpected error output")
        return
    result.check_returncode()
    return result.stdout


class Author(unittest.TestCase):
    def setUp(self):
        self.raw = call("template")
        self.package = json.loads(self.raw)

    def test_transfer(self):
        self.assertEqual(self.raw, TOOL.with_name("firefly.json").read_bytes())
        local = {"build": r"C:\PRIVATE\bin", "model": r"C:\PRIVATE\a.gguf",
                 "key": "PRIVATE", "observed": True}
        exported = call("export", {"package": self.package, "local": local})
        self.assertEqual(exported, self.raw)
        preview = json.loads(call("export-preview", {"package": self.package, "local": local}))
        self.assertEqual(preview, {"filename": "firefly-demo-1.0.0.json",
                                   "bytes": len(self.raw),
                                   "sha256": sha256(self.raw).hexdigest(),
                                   "package": self.package})
        self.assertNotIn(b"PRIVATE", call("export-preview", {"package": self.package, "local": local}))
        call("export-preview", {"package": self.package}, invalid=True)
        self.assertEqual(json.loads(call("check", exported)), {"valid": True})
        self.assertEqual(json.loads(call("pec", exported)), self.package["engine"])
        profile = {"build": "/opt/new build", "model": "/tmp/模型 a.gguf",
                   "port": 9012, "context": 4096, "gpu_layers": 0, "format": "gguf"}
        request = {"package": json.loads(exported), "profile": profile}
        view = json.loads(call("preview", request))
        self.assertTrue(view["declared"])
        self.assertEqual(view["build"], profile["build"])
        self.assertEqual(view["relativeExecutable"], "bin/firefly")
        self.assertEqual({p["flag"]: p["value"] for p in view["parameters"]},
                         {"--model-path": profile["model"], "--server-port": 9012,
                          "--bind": "127.0.0.1", "-c": 4096, "-ngl": 0})
        profile["format"] = "basalt_pack"
        view = json.loads(call("preview", request))
        self.assertFalse(view["declared"])
        self.assertEqual((view["trust"], view["support"]), ("external", "unknown"))
        for key, value in [("port", True), ("port", 65536), ("context", 0),
                           ("model", ""), ("loopback", "0.0.0.0")]:
            call("preview", dict(request, profile=dict(profile, **{key: value})), invalid=True)

    def test_export_filename_avoids_windows_reserved_names(self):
        root = TOOL.resolve().parents[2]
        with patch.object(sys, "path", [str(root), *sys.path]):
            module = import_module("tools.engine-package.author")
        reserved = (("CON", "PRN", "AUX", "NUL")
                    + tuple(f"COM{index}" for index in range(1, 10))
                    + tuple(f"LPT{index}" for index in range(1, 10)))
        for name in reserved:
            mixed = "".join(c.upper() if i % 2 == 0 else c.lower()
                            for i, c in enumerate(name))
            for variant in {name, name.lower(), name.capitalize(), mixed}:
                package = {"id": f"{variant}.demo", "version": "1.0.0"}
                self.assertEqual(module.export_filename(package),
                                 f"engine-{variant}.demo-1.0.0.json")
        for name in ("con", "com0.demo", "com10.demo", "lpt0.demo", "lpt10.demo",
                     "console.demo", "con-worker", "engine-con.demo", "demo.con",
                     "firefly-demo"):
            self.assertEqual(module.export_filename({"id": name, "version": "2.3.4"}),
                             f"{name}-2.3.4.json")

    def test_local_preview_success_and_cancel_leave_no_binding(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            profile = directory / "bob"
            profile.mkdir()
            engine = directory / "PRIVATE engine"
            engine.write_bytes(b"inert data")
            exported = call("export", {"package": self.package, "local": {}})
            params = {"build": str(directory / "build"), "model": str(directory / "model.gguf"),
                      "port": 9012, "context": 4096, "gpu_layers": 0,
                      "format": "basalt_pack"}
            request = {"package": json.loads(exported), "profile": params}
            preview = json.loads(call("preview", request))
            self.assertFalse(preview["declared"])
            self.assertEqual((preview["trust"], preview["support"]),
                             ("external", "unknown"))

            digest = sha256(exported).hexdigest()
            result = subprocess.run(
                [sys.executable, "-IBS", str(TOOL.with_name("binding.py")),
                 "preview", str(profile), digest, str(engine)],
                input=exported, capture_output=True, check=False)
            self.assertEqual(result.returncode, 0, result.stderr)
            plan = json.loads(result.stdout)
            self.assertEqual((plan["id"], plan["version"], plan["sha256"]),
                             (self.package["id"], self.package["version"], digest))
            self.assertEqual((plan["trust"], plan["support"]), ("external", "unknown"))
            self.assertTrue(plan["confirmation"])
            self.assertNotIn("start_confirmation", plan)
            self.assertTrue(Path(plan["profile"]).samefile(profile))
            self.assertTrue(Path(plan["local"]["path"]).samefile(engine))
            # After a successful preview, stopping (the documented cancel) leaves
            # the profile empty and the selected file untouched: no binding exists.
            self.assertEqual(list(profile.iterdir()), [])
            self.assertEqual(engine.read_bytes(), b"inert data")

    def test_private_share_import_does_not_authorize_launch(self):
        root = TOOL.resolve().parents[2]
        with patch.object(sys, "path", [str(root), *sys.path]):
            launch = import_module("tools.engine-package.first_launch")
            catalog = import_module("scripts.plugin_market.private_catalog")

        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            alice, bob = directory / "PRIVATE-alice", directory / "bob"
            alice.mkdir()
            bob.mkdir()
            engine = bob / "selected"
            engine.write_bytes(b"inert data")
            self.package["name"] = "Shared Firefly"
            local = {"build": str(alice), "model": str(alice / "private.gguf"),
                     "port": 8011, "key": "PRIVATE"}
            raw = call("export", {"package": self.package, "local": local})
            self.assertEqual(json.loads(raw), self.package)
            self.assertNotIn(b"PRIVATE", raw)
            digest = sha256(raw).hexdigest()

            def market(*args, data=b""):
                command = [sys.executable, "-IBS", catalog.__file__,
                           str(directory / "catalog"), *map(str, args)]
                return subprocess.check_output(command, input=data, timeout=10)

            market("init")
            share = json.loads(market("submit", "alice", digest, data=raw))["share"]
            self.assertEqual(market("fetch", share), raw)
            params = {"build": str(bob), "model": str(bob / "model.gguf"),
                      "port": 9012, "context": 4096, "gpu_layers": 0, "format": "basalt_pack"}
            args = bob, engine, share, json.dumps(params)
            plan = json.loads(market("preview", *args))
            self.assertEqual(plan["preview"], json.loads(call("preview", {
                "package": self.package, "profile": params})))
            self.assertFalse(plan["preview"]["declared"])
            self.assertFalse(plan["package"]["verified"])
            self.assertEqual(list(bob.iterdir()), [engine])
            token = plan["confirmation"]
            result = json.loads(market("import", *args, "--confirm", token))
            self.assertTrue(result["bound"])
            self.assertEqual((result["sha256"], result["trust"]), (digest, "external"))
            self.assertNotIn("start_confirmation", result)

            host = launch.FirstLaunch()
            selection = bob, digest, engine
            request = (*selection, b'{"alias":"synthetic"}')
            pending = host.request(*request)
            self.assertEqual(pending["support"], "unknown")
            with self.assertRaisesRegex(launch.author.Invalid, "confirm this start"):
                with host.confirm(token, *request):
                    self.fail("import confirmation authorized a start")

            market("withdraw", "alice", share)
            self.assertTrue(launch.binding.check(*selection)["bound"])
            self.assertFalse(catalog.link.revoke(bob, digest, confirmed=True)["bound"])
            with self.assertRaisesRegex(launch.author.Invalid, "no active binding"):
                launch.binding.check(*selection)
            with launch.binding.database(launch.binding.location(bob), "check") as db:
                self.assertEqual(db.execute("SELECT raw, binding FROM packages").fetchall(),
                                 [(raw, None)])
            self.assertEqual(engine.read_bytes(), b"inert data")
            self.assertEqual(list(alice.iterdir()), [])

    def test_market_bound_profiles_isolated_across_update_withdraw_and_unbind(self):
        root = TOOL.resolve().parents[2]
        with patch.object(sys, "path", [str(root), *sys.path]):
            catalog = import_module("scripts.plugin_market.private_catalog")
        binding_script = TOOL.with_name("binding.py")
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            cwd = directory / "cwd"
            cwd.mkdir()
            catalog_dir = directory / "private catalog"
            profile_a, profile_b = directory / "profile-a", directory / "profile-b"
            profile_a.mkdir()
            profile_b.mkdir()
            files = {
                profile_a: (directory / "inert-a", b"inert A, never run"),
                profile_b: (directory / "inert-b", b"inert B, never run"),
            }
            for path, content in files.values():
                path.write_bytes(content)
            file_info = {profile: (path, content, path.stat())
                         for profile, (path, content) in files.items()}

            raw1 = self.raw
            digest1 = sha256(raw1).hexdigest()
            package2 = json.loads(json.dumps(self.package))
            package2["version"] = "2.0.0"
            raw2 = call("export", {"package": package2, "local": {}})
            digest2 = sha256(raw2).hexdigest()
            params = {"build": "/synthetic/build", "model": "/synthetic/model.gguf",
                      "port": 9300, "format": "gguf", "context": 2048, "gpu_layers": 0}
            params_arg = json.dumps(params)

            def market(*args, data=b""):
                return subprocess.run(
                    [sys.executable, "-IBS", catalog.__file__, str(catalog_dir),
                     *map(str, args)], input=data, capture_output=True,
                    timeout=15, cwd=cwd)

            def market_ok(*args, data=b""):
                proc = market(*args, data=data)
                self.assertEqual(proc.returncode, 0, proc.stderr)
                return json.loads(proc.stdout)

            def binding_cmd(*args):
                return subprocess.run(
                    [sys.executable, "-IBS", str(binding_script), *map(str, args)],
                    input=b"", capture_output=True, timeout=15, cwd=cwd)

            def check(profile):
                path = file_info[profile][0]
                proc = binding_cmd("check", profile, digest1, path)
                self.assertEqual(proc.returncode, 0, proc.stderr)
                return json.loads(proc.stdout)

            def assert_files_unchanged():
                for path, content, info in file_info.values():
                    self.assertEqual(path.read_bytes(), content)
                    now = path.stat()
                    self.assertEqual((now.st_dev, now.st_ino, now.st_size,
                                      now.st_mtime_ns),
                                     (info.st_dev, info.st_ino, info.st_size,
                                      info.st_mtime_ns))

            market_ok("init")
            share1 = market_ok("submit", "alice", digest1, data=raw1)["share"]
            self.assertEqual(share1, "alice/firefly-demo@1.0.0")
            for profile, (path, content) in files.items():
                self.assertEqual(list(profile.iterdir()), [])
                preview = market_ok("preview", profile, path, share1, params_arg)
                self.assertNotIn("start_confirmation", preview)
                self.assertTrue(Path(preview["local"]["path"]).samefile(path))
                imported = market_ok("import", profile, path, share1, params_arg,
                                     "--confirm", preview["confirmation"])
                self.assertEqual((imported["bound"], imported["sha256"],
                                  imported["trust"]), (True, digest1, "external"))
                self.assertNotIn("start_confirmation", imported)
            expected = check(profile_a)
            self.assertEqual(expected, check(profile_b))
            self.assertEqual((expected["bound"], expected["id"], expected["version"],
                              expected["sha256"], expected["trust"], expected["support"]),
                             (True, "firefly-demo", "1.0.0", digest1,
                              "external", "unknown"))
            assert_files_unchanged()
            for profile in (profile_a, profile_b):
                self.assertEqual([entry.name for entry in profile.iterdir()],
                                 [".plinth-engine-bindings-v1"])

            # Catalog update and withdrawal of the bound version must not
            # silently rebind either independent configuration.
            share2 = market_ok("submit", "alice", digest2, data=raw2)["share"]
            self.assertEqual(share2, "alice/firefly-demo@2.0.0")
            self.assertEqual(check(profile_a), expected)
            self.assertEqual(check(profile_b), expected)
            assert_files_unchanged()
            self.assertEqual(market_ok("withdraw", "alice", share1),
                             {"withdrawn": share1})
            self.assertEqual(check(profile_a), expected)
            self.assertEqual(check(profile_b), expected)
            assert_files_unchanged()

            # Explicit unbind clears only A; B stays bound and both inert files
            # and the catalog stay untouched.
            revoked = binding_cmd("revoke", profile_a, digest1, "--confirm")
            self.assertEqual(revoked.returncode, 0, revoked.stderr)
            self.assertEqual(json.loads(revoked.stdout),
                             {"bound": False, "sha256": digest1})
            no_a = binding_cmd("check", profile_a, digest1, file_info[profile_a][0])
            self.assertNotEqual(no_a.returncode, 0)
            self.assertEqual(no_a.stdout, b"")
            self.assertIn(b"no active binding", no_a.stderr)
            self.assertNotIn(b"Traceback", no_a.stderr)
            self.assertEqual(check(profile_b), expected)
            assert_files_unchanged()
            self.assertEqual(list(cwd.iterdir()), [])

    def test_closed_schema(self):
        for data in [b"[]", b"\xff", b"{" * 17000, b"[" * 1200,
                     self.raw.replace(b'"schema":1', b'"schema":1,"schema":1'),
                     self.raw.replace(b'"name"', b'"name":"PRIVATE","name"'),
                     self.raw.replace(b"firefly-demo", b"other", 1),
                     dict(self.package, version="1.2"), dict(self.package, schemaVersion=True),
                     dict(self.package, kind="code"), dict(self.package, author="PRIVATE")]:
            call("check", data, invalid=True)
        for change in [{"executable": path} for path in
                       ["../PRIVATE", "/PRIVATE", "C:/PRIVATE", "bin/NUL.exe", "a\\b",
                        "bad;cmd", "bin/..", "\ud800", "a//b"]] + [
            {"args": ["--model", "PRIVATE", "--port", "{port}"]},
            {"args": ["-m", "{model}"]}, {"formats": ["gguf", "gguf"]},
            {"trust": "signed"}, {"env": {"TOKEN": "PRIVATE"}}, {"script": "PRIVATE"},
            {"schema": True}, {"contract": "plinth.engine/v2"},
        ]:
            package = dict(self.package, engine=dict(self.package["engine"], **change))
            call("export", {"package": package, "local": {}}, invalid=True)

    def test_slots(self):
        engine = self.package["engine"]
        engine["args"] = ["-m", "{model}", "--port", "{port}"]
        engine["formats"] = []
        call("check", self.package)
        for tail in [["--api-key", "PRIVATE"], ["--bind", "{port}"], ["--host", "0.0.0.0"],
                     ["--server-port", "{port}"], ["--model", "{model}"], ["@file"]]:
            bad = dict(engine, args=engine["args"] + tail)
            call("check", dict(self.package, engine=bad), invalid=True)

    def test_shared_reordered_slots_vector(self):
        root = TOOL.resolve().parents[2]
        raw = (root / "crates/plinth-engines/tests/fixtures/preview-slots.json").read_bytes()
        engine = json.loads(raw)
        package = {"id": engine["engine_id"], "version": "1.0.0",
                   "name": "Synthetic Slots", "kind": "engine",
                   "schemaVersion": 1, "engine": engine}
        # The shared vector is the exact description the author tool exports;
        # accept only a final LF/CRLF difference from checkout line endings.
        pec = call("pec", package)
        normalized = raw.replace(b"\r\n", b"\n")
        self.assertIn(normalized, (pec, pec + b"\n"))
        profile = {"build": "/synthetic/build", "model": "/synthetic/model.gguf",
                   "port": 9300, "format": "basalt_pack"}
        view = json.loads(call("preview", {"package": package, "profile": profile}))
        slots = [p["slot"] for p in view["parameters"]]
        self.assertEqual(slots, ["loopback", "port", "model"])
        self.assertEqual(set(slots), {"model", "port", "loopback"})
        self.assertEqual(len(slots), 3)


if __name__ == "__main__":
    unittest.main()
