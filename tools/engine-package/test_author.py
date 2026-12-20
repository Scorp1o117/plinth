"""Exercise the same stdin/stdout interface as an assistant or a human author."""

import json
from pathlib import Path
import subprocess
import sys
import unittest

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


if __name__ == "__main__":
    unittest.main()
