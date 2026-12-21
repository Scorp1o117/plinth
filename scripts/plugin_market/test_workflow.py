"""End-to-end two-profile plugin catalog workflow through the real CLIs."""

from hashlib import sha256
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MARKET = ROOT / "scripts/plugin_market/private_catalog.py"
BROWSE = ROOT / "scripts/plugin_market/browse.py"
AUTHOR = ROOT / "tools/engine-package/author.py"
BINDING = ROOT / "tools/engine-package/binding.py"
PEC_KEYS = {"schema", "contract", "engine_id", "executable", "args", "formats"}


class TwoProfileWorkflowTest(unittest.TestCase):
    def call(self, script, *args, data=b""):
        return subprocess.run([sys.executable, "-IBS", str(script), *map(str, args)],
                              input=data, capture_output=True, timeout=15)

    def ok(self, script, *args, data=b""):
        proc = self.call(script, *args, data=data)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        return proc

    def json_ok(self, script, *args, data=b""):
        return json.loads(self.ok(script, *args, data=data).stdout)

    def rejected(self, script, *args, data=b""):
        proc = self.call(script, *args, data=data)
        self.assertNotEqual(proc.returncode, 0)
        self.assertEqual(proc.stdout, b"")
        self.assertNotIn(b"Traceback", proc.stderr)
        return proc

    def test_author_share_browse_pec_import_update_rollback(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            catalog = root / "private catalog"
            alice = root / "Alice profile"
            bob = root / "Bob profile"
            alice.mkdir()
            bob.mkdir()
            self.assertEqual(list(alice.iterdir()), [])
            self.assertEqual(list(bob.iterdir()), [])
            inert_content = b"inert synthetic selection"
            inert = root / "inert file"
            inert.write_bytes(inert_content)
            params = {"build": str(root / "build"),
                      "model": str(root / "model.gguf"),
                      "format": "basalt_pack", "port": 9012,
                      "context": 4096, "gpu_layers": 0}
            params_arg = json.dumps(params)

            draft = json.loads(self.ok(AUTHOR, "template").stdout)
            self.assertEqual(self.json_ok(AUTHOR, "check", data=json.dumps(draft).encode()),
                             {"valid": True})
            raw1 = self.ok(AUTHOR, "export", data=json.dumps({
                "package": draft, "local": {"secret": "PRIVATE-local"}}).encode()).stdout
            self.assertNotIn(b"PRIVATE-local", raw1)
            draft2 = json.loads(json.dumps(draft))
            draft2["version"] = "2.0.0"
            draft2["engine"]["executable"] = "bin/firefly-v2"
            raw2 = self.ok(AUTHOR, "export", data=json.dumps({
                "package": draft2, "local": {}}).encode()).stdout
            digest1 = sha256(raw1).hexdigest()
            digest2 = sha256(raw2).hexdigest()

            self.json_ok(MARKET, catalog, "init")
            submitted1 = self.json_ok(MARKET, catalog, "submit", "alice", digest1, data=raw1)
            share1 = submitted1["share"]
            self.assertEqual(share1, "alice/firefly-demo@1.0.0")
            search1 = self.json_ok(MARKET, catalog, "search", "firefly")
            self.assertEqual([entry["share"] for entry in search1], [share1])
            self.assertEqual(search1[0]["sha256"], digest1)

            pec1 = self.ok(BROWSE, catalog, "--pec", data=(share1 + "\n").encode()).stdout
            self.assertEqual(pec1, self.ok(AUTHOR, "pec", data=raw1).stdout)
            self.assertEqual(set(json.loads(pec1)), PEC_KEYS)
            self.assertLessEqual(len(pec1), 16 * 1024)
            self.assertFalse(pec1.endswith(b"\n"))
            self.assertIn(b"{model}", pec1)
            self.assertIn(b"{port}", pec1)
            for secret in (str(root), str(alice), str(bob), str(inert),
                           "PRIVATE-local", "confirmation"):
                self.assertNotIn(secret.encode(), pec1)

            preview1 = self.json_ok(BROWSE, catalog, bob, inert, params_arg, "--json",
                                    data=(share1 + "\n").encode())
            self.assertEqual(preview1["selection"]["share"], share1)
            self.assertEqual(preview1["version"], "1.0.0")
            self.assertEqual(preview1["source"], "catalog")
            self.assertEqual(preview1["preview"]["package"]["sha256"], digest1)
            self.assertFalse(preview1["preview"]["package"]["verified"])
            self.assertFalse(preview1["binding_written"])
            self.assertTrue(preview1["permissions"]["import_requires_separate_confirmation"])
            token1 = preview1["preview"]["confirmation"]
            self.assertEqual(list(alice.iterdir()), [])
            self.assertEqual(list(bob.iterdir()), [])

            self.rejected(MARKET, catalog, "import", bob, inert, share1, params_arg)
            self.assertEqual(list(bob.iterdir()), [])
            imported1 = self.json_ok(MARKET, catalog, "import", bob, inert, share1,
                                     params_arg, "--confirm", token1)
            self.assertTrue(imported1["bound"])
            self.assertEqual((imported1["sha256"], imported1["trust"]),
                             (digest1, "external"))
            self.assertTrue(self.json_ok(BINDING, "check", bob, digest1, inert)["bound"])
            self.assertEqual([entry.name for entry in bob.iterdir()],
                             [".plinth-engine-bindings-v1"])
            self.assertEqual(list(alice.iterdir()), [])
            fetched1 = self.ok(MARKET, catalog, "fetch", share1).stdout
            self.assertEqual(fetched1, raw1)
            offline = root / "offline copy.json"
            offline.write_bytes(fetched1)

            submitted2 = self.json_ok(MARKET, catalog, "submit", "alice", digest2, data=raw2)
            share2 = submitted2["share"]
            search2 = self.json_ok(MARKET, catalog, "search", "firefly")
            self.assertEqual([entry["share"] for entry in search2], [share1, share2])
            compare_update = self.json_ok(MARKET, catalog, "compare", bob, inert,
                                          digest1, share2)
            self.assertEqual(compare_update["change"], "different-version")
            self.assertTrue(compare_update["old_binding_retained"])
            pec2 = self.ok(BROWSE, catalog, "--pec", data=(share2 + "\n").encode()).stdout
            self.assertEqual(pec2, self.ok(AUTHOR, "pec", data=raw2).stdout)
            self.assertNotEqual(pec2, pec1)
            self.assertEqual(set(json.loads(pec2)), PEC_KEYS)
            self.assertLessEqual(len(pec2), 16 * 1024)
            preview2 = self.json_ok(BROWSE, catalog, bob, inert, params_arg, "--json",
                                    data=(share2 + "\n").encode())
            self.assertEqual(preview2["selection"]["share"], share2)
            self.assertEqual(preview2["version"], "2.0.0")
            imported2 = self.json_ok(MARKET, catalog, "import", bob, inert, share2,
                                     params_arg, "--confirm",
                                     preview2["preview"]["confirmation"])
            self.assertTrue(imported2["bound"])
            self.assertTrue(self.json_ok(BINDING, "check", bob, digest2, inert)["bound"])
            self.assertFalse(self.json_ok(BINDING, "revoke", bob, digest1, "--confirm")["bound"])
            self.rejected(BINDING, "check", bob, digest1, inert)
            self.assertTrue(self.json_ok(BINDING, "check", bob, digest2, inert)["bound"])
            fetched2 = self.ok(MARKET, catalog, "fetch", share2).stdout
            self.assertEqual(fetched2, raw2)
            offline2 = root / "offline v2.json"
            offline2.write_bytes(fetched2)

            self.assertEqual(self.json_ok(MARKET, catalog, "withdraw", "alice", share2),
                             {"withdrawn": share2})
            self.assertTrue(self.json_ok(BINDING, "check", bob, digest2, inert)["bound"])
            compare_back = self.json_ok(MARKET, catalog, "compare", bob, inert,
                                        digest2, share1)
            self.assertEqual(compare_back["change"], "different-version")
            self.assertTrue(compare_back["current"]["catalog_match"]["withdrawn"])
            self.assertEqual(compare_back["target"]["sha256"], digest1)
            self.assertFalse(compare_back["target"]["withdrawn"])
            self.assertTrue(compare_back["old_binding_retained"])
            preview1b = self.json_ok(BROWSE, catalog, bob, inert, params_arg, "--json",
                                     data=(share1 + "\n").encode())
            self.assertEqual(preview1b["selection"]["share"], share1)
            self.assertEqual(preview1b["version"], "1.0.0")
            imported3 = self.json_ok(MARKET, catalog, "import", bob, inert, share1,
                                     params_arg, "--confirm",
                                     preview1b["preview"]["confirmation"])
            self.assertTrue(imported3["bound"])
            self.assertTrue(self.json_ok(BINDING, "check", bob, digest1, inert)["bound"])
            self.assertFalse(self.json_ok(BINDING, "revoke", bob, digest2, "--confirm")["bound"])
            self.rejected(BINDING, "check", bob, digest2, inert)
            self.assertTrue(self.json_ok(BINDING, "check", bob, digest1, inert)["bound"])
            self.assertEqual([entry["share"] for entry in
                              self.json_ok(MARKET, catalog, "search", "firefly")], [share1])
            self.rejected(MARKET, catalog, "fetch", share2)
            self.assertEqual(list(alice.iterdir()), [])
            self.assertEqual([entry.name for entry in bob.iterdir()],
                             [".plinth-engine-bindings-v1"])
            self.assertEqual(inert.read_bytes(), inert_content)
            self.assertEqual(offline.read_bytes(), raw1)
            self.assertEqual(offline2.read_bytes(), raw2)


if __name__ == "__main__":
    unittest.main()
