"""Offline CLI tests for the local Pi author entry; synthetic files only."""

from hashlib import sha256
from importlib import import_module
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

TOOL = Path(__file__).with_name("pi_author.py")
AUTHOR = Path(__file__).with_name("author.py")
BINDING = Path(__file__).with_name("binding.py")
ADAPTER = {
    "id": "synthetic-adapter",
    "version": "2.3.4",
    "name": "Synthetic Adapter",
    "executable": "bin/synthetic-adapter",
    "args": ["-m", "{model}", "--port", "{port}"],
    "formats": ["gguf"],
}
PARAMS = {"build": "/synthetic/build", "model": "/synthetic/model.gguf",
          "port": 9300, "format": "basalt_pack"}


def cli(script, *args, data=b"", cwd=None, invalid=False):
    raw = data if isinstance(data, bytes) else json.dumps(data).encode()
    result = subprocess.run([sys.executable, "-I", "-B", str(script), *args],
                            input=raw, capture_output=True, check=False, cwd=cwd)
    if invalid:
        if (result.returncode != 2 or result.stdout or not result.stderr
                or b"PRIVATE" in result.stderr or b"Traceback" in result.stderr):
            raise AssertionError("unexpected error output")
        return
    result.check_returncode()
    return result.stdout


class PiAuthor(unittest.TestCase):
    def test_describe_adapts_template_for_existing_consumer(self):
        with tempfile.TemporaryDirectory() as tmp:
            cwd = Path(tmp)
            result = json.loads(cli(TOOL, "describe", data={"overrides": ADAPTER},
                                    cwd=cwd))
            self.assertEqual((result["action"], result["writes_nothing"],
                              result["authorized"], result["executed"]),
                             ("describe", True, False, False))
            package = result["package"]
            self.assertEqual((package["id"], package["version"], package["name"]),
                             (ADAPTER["id"], ADAPTER["version"], ADAPTER["name"]))
            self.assertEqual((package["kind"], package["schemaVersion"]),
                             ("engine", 1))
            engine = package["engine"]
            self.assertEqual((engine["engine_id"], engine["executable"],
                              engine["args"], engine["formats"]),
                             (ADAPTER["id"], ADAPTER["executable"],
                              ADAPTER["args"], ADAPTER["formats"]))
            self.assertEqual((engine["schema"], engine["contract"]),
                             (1, "plinth.engine/v1"))
            self.assertEqual(result["description"], engine)
            pec = cli(AUTHOR, "pec", data=package)
            self.assertEqual(json.loads(pec), result["description"])
            self.assertEqual(result["description_sha256"], sha256(pec).hexdigest())
            exported = cli(AUTHOR, "export", data={"package": package, "local": {}})
            self.assertEqual(result["package_sha256"], sha256(exported).hexdigest())
            self.assertEqual(list(cwd.iterdir()), [])

            template = json.loads(cli(TOOL, "describe", cwd=cwd))
            self.assertEqual(template["package"], json.loads(cli(AUTHOR, "template")))
            self.assertEqual(list(cwd.iterdir()), [])

    def test_templates_lists_source_templates_formats_and_previews_directly(self):
        with tempfile.TemporaryDirectory() as tmp:
            cwd = Path(tmp)
            listing = json.loads(cli(TOOL, "templates", cwd=cwd))
            self.assertEqual((listing["action"], listing["writes_nothing"],
                              listing["authorized"], listing["executed"]),
                             ("templates", True, False, False))
            self.assertLessEqual(len(json.dumps(
                listing, ensure_ascii=False, separators=(",", ":")).encode("utf-8")),
                16 * 1024)
            template_source = json.loads(cli(AUTHOR, "template", cwd=cwd))
            self.assertEqual(len(listing["templates"]), 1)
            entry = listing["templates"][0]
            self.assertEqual((entry["id"], entry["version"], entry["name"]),
                             (template_source["id"], template_source["version"],
                              template_source["name"]))
            self.assertEqual(entry["declared_formats"],
                             template_source["engine"]["formats"])
            slots = [slot[1:-1] for slot in template_source["engine"]["args"][1::2]]
            self.assertEqual(entry["profile_fields"],
                             ["build"] + [key for key in slots if key != "loopback"] + ["format"])
            self.assertEqual(entry["overrides"], {
                "id": template_source["id"],
                "version": template_source["version"],
                "name": template_source["name"],
                "executable": template_source["engine"]["executable"],
                "args": template_source["engine"]["args"],
                "formats": template_source["engine"]["formats"],
            })
            self.assertEqual(entry["formats"], listing["formats"])
            self.assertTrue(listing["formats"])
            root = TOOL.resolve().parents[2]
            with patch.object(sys, "path", [str(root), *sys.path]):
                module = import_module("tools.engine-package.pi_author")
            self.assertEqual(listing["formats"], list(module.author.FORMATS))

            # Every listed format and template overrides entry is directly
            # usable by the existing preview action.
            for fmt in listing["formats"]:
                profile = {"build": "/synthetic/build",
                           "model": "/synthetic/model.gguf", "port": 9300,
                           "context": 2048, "gpu_layers": 0, "format": fmt}
                self.assertEqual(set(profile), set(entry["profile_fields"]))
                result = json.loads(cli(TOOL, "preview", data={
                    "overrides": entry["overrides"], "profile": profile}, cwd=cwd))
                self.assertEqual(result["action"], "preview")
                self.assertEqual(result["preview"]["format"], fmt)
                self.assertEqual(result["preview"]["declared"],
                                 fmt in entry["declared_formats"])
                self.assertEqual(result["package"]["id"], entry["id"])
            self.assertEqual(list(cwd.iterdir()), [])

            # The list is derived from the existing template/format source,
            # not a second hardcoded list.
            synthetic = json.loads(json.dumps(template_source))
            synthetic["engine"]["formats"] = ["synthetic_fmt"]
            with patch.object(module.author, "FORMATS",
                              ("synthetic_fmt", "other_fmt")), \
                    patch.object(module.author, "run", return_value=synthetic):
                derived = module.templates({})
            self.assertEqual(derived["formats"], ["synthetic_fmt", "other_fmt"])
            self.assertEqual(derived["templates"][0]["declared_formats"],
                             ["synthetic_fmt"])

            for extra in ({"overrides": ADAPTER}, {"profile": PARAMS},
                          {"private_profile": "PRIVATE"}, {"selected_file": "PRIVATE"},
                          {"command": "PRIVATE"}):
                cli(TOOL, "templates", data=extra, invalid=True, cwd=cwd)
            cli(TOOL, "templates", data=b" " * (16 * 1024 + 1),
                invalid=True, cwd=cwd)
            self.assertEqual(list(cwd.iterdir()), [])

    def test_changes_summarizes_public_differences_without_values(self):
        with tempfile.TemporaryDirectory() as tmp:
            cwd = Path(tmp)
            empty = json.loads(cli(TOOL, "changes", cwd=cwd))
            self.assertEqual(empty, {
                "writes_nothing": True, "authorized": False, "executed": False,
                "action": "changes", "changed_fields": [],
                "format_additions": [], "format_removals": [],
            })
            explicit = {
                "id": "changed-id", "version": "2.3.4",
                "name": "PRIVATE Changed", "executable": "bin/PRIVATE",
                "args": ["-m", "{model}", "--port", "{port}"],
                "formats": ["gguf", "sherpa_onnx"],
            }
            result = json.loads(cli(TOOL, "changes",
                                    data={"overrides": explicit}, cwd=cwd))
            self.assertEqual(set(result), {"writes_nothing", "authorized",
                                          "executed", "action", "changed_fields",
                                          "format_additions", "format_removals"})
            self.assertEqual((result["action"], result["writes_nothing"],
                              result["authorized"], result["executed"]),
                             ("changes", True, False, False))
            self.assertEqual(result["changed_fields"],
                             ["id", "version", "name", "executable", "args", "formats"])
            self.assertEqual(result["format_additions"], ["sherpa_onnx"])
            self.assertEqual(result["format_removals"], ["strata_pack"])
            response = json.dumps(result, ensure_ascii=False)
            for private in ("PRIVATE", "changed-id", "2.3.4", "bin/PRIVATE",
                            "PRIVATE Changed"):
                self.assertNotIn(private, response)

            formats_only = json.loads(cli(TOOL, "changes", data={
                "overrides": {"formats": ["gguf", "sherpa_onnx"]}}, cwd=cwd))
            self.assertEqual(formats_only["changed_fields"], ["formats"])
            self.assertEqual(formats_only["format_additions"], ["sherpa_onnx"])
            self.assertEqual(formats_only["format_removals"], ["strata_pack"])

            for data in (
                {"overrides": ADAPTER, "private_profile": "PRIVATE"},
                {"overrides": ADAPTER, "selected_file": "PRIVATE"},
                {"overrides": ADAPTER, "command": "PRIVATE"},
                {"overrides": ADAPTER, "profile": PARAMS},
                {"overrides": ADAPTER, "local": {"build": "PRIVATE"}},
                {"overrides": {"name": "Valid", "private_profile": "PRIVATE"}},
                {"overrides": {"name": "Valid", "command": "PRIVATE"}},
            ):
                cli(TOOL, "changes", data=data, invalid=True, cwd=cwd)
            cli(TOOL, "changes", data=b" " * (16 * 1024 + 1),
                invalid=True, cwd=cwd)
            invalid_format = subprocess.run(
                [sys.executable, "-I", "-B", str(TOOL), "changes"],
                input=json.dumps({"overrides": {"formats": ["PRIVATE-FORMAT"]}}).encode(),
                capture_output=True, cwd=cwd, check=False)
            self.assertEqual(invalid_format.returncode, 2)
            self.assertEqual(invalid_format.stdout, b"")
            stderr = invalid_format.stderr.decode("utf-8")
            self.assertEqual(stderr.splitlines(), ["invalid or duplicate PEC format"])
            self.assertNotIn("PRIVATE", stderr)
            self.assertEqual(list(cwd.iterdir()), [])

    def test_pec_text_matches_author_and_desktop_input_bounds(self):
        with tempfile.TemporaryDirectory() as tmp:
            cwd = Path(tmp)
            adapter = dict(ADAPTER, executable="bin/合成")
            result = json.loads(cli(TOOL, "pec", data={"overrides": adapter}, cwd=cwd))
            self.assertEqual((result["action"], result["writes_nothing"],
                              result["authorized"], result["executed"]),
                             ("pec", True, False, False))
            text = result["text"]
            raw = text.encode("utf-8")
            self.assertEqual(result["bytes"], len(raw))
            self.assertLessEqual(len(raw), 16 * 1024)
            self.assertGreater(len(raw), len(text))
            self.assertNotIn("PRIVATE", text)
            self.assertNotIn("/synthetic", text)
            parsed = json.loads(text)
            self.assertEqual(list(parsed), ["schema", "contract", "engine_id",
                                            "executable", "args", "formats"])
            self.assertEqual((parsed["engine_id"], parsed["executable"]),
                             (adapter["id"], adapter["executable"]))
            self.assertEqual(json.dumps(parsed, ensure_ascii=False,
                                        separators=(",", ":")), text)
            package = json.loads(cli(TOOL, "describe",
                                     data={"overrides": adapter}, cwd=cwd))["package"]
            self.assertEqual(cli(AUTHOR, "pec", data=package), raw)
            cli(TOOL, "pec", data={"overrides": adapter, "profile": PARAMS},
                invalid=True, cwd=cwd)
            cli(TOOL, "pec", data={"overrides": adapter, "private_profile": "PRIVATE"},
                invalid=True, cwd=cwd)
            cli(TOOL, "pec", data={"overrides": adapter, "selected_file": "PRIVATE"},
                invalid=True, cwd=cwd)
            cli(TOOL, "pec", data={"overrides": adapter, "command": "PRIVATE"},
                invalid=True, cwd=cwd)
            cli(TOOL, "pec", data=b" " * (16 * 1024 + 1), invalid=True, cwd=cwd)
            self.assertEqual(list(cwd.iterdir()), [])

    def test_export_text_matches_author_and_catalog_submit(self):
        root = TOOL.resolve().parents[2]
        catalog = root / "scripts/plugin_market/private_catalog.py"
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            cwd = directory / "cwd"
            cwd.mkdir()
            adapter = dict(ADAPTER, id="share-fixture", name="Synthetic 适配",
                           executable="bin/合成")
            result = json.loads(cli(TOOL, "export", data={"overrides": adapter},
                                    cwd=cwd))
            self.assertEqual((result["action"], result["writes_nothing"],
                              result["authorized"], result["executed"]),
                             ("export", True, False, False))
            text = result["text"]
            raw = text.encode("utf-8")
            self.assertEqual(result["bytes"], len(raw))
            self.assertLessEqual(len(raw), 16 * 1024)
            self.assertNotIn("PRIVATE", text)
            self.assertNotIn("/synthetic", text)
            self.assertFalse(text.endswith("\n"))
            parsed = json.loads(text)
            self.assertEqual(list(parsed), ["id", "version", "name", "kind",
                                            "schemaVersion", "engine"])
            self.assertEqual((parsed["id"], parsed["name"],
                              parsed["engine"]["executable"]),
                             (adapter["id"], adapter["name"], adapter["executable"]))
            package = json.loads(cli(TOOL, "describe",
                                     data={"overrides": adapter}, cwd=cwd))["package"]
            exported = cli(AUTHOR, "export", data={
                "package": package, "local": {"build": "PRIVATE"}}, cwd=cwd)
            self.assertEqual(raw, exported)
            catalog_dir = directory / "private catalog"

            def market(*args, data=b""):
                command = [sys.executable, "-IBS", str(catalog), str(catalog_dir),
                           *map(str, args)]
                return subprocess.check_output(command, input=data, timeout=10)

            market("init")
            digest = sha256(raw).hexdigest()
            share = json.loads(market("submit", "alice", digest, data=raw))["share"]
            self.assertEqual(market("fetch", share), raw)
            for extra in ({"profile": PARAMS}, {"private_profile": "PRIVATE"},
                          {"selected_file": "PRIVATE"},
                          {"local": {"build": "PRIVATE"}},
                          {"command": "PRIVATE"}):
                cli(TOOL, "export", data=dict({"overrides": adapter}, **extra),
                    invalid=True, cwd=cwd)
            cli(TOOL, "export", data=b" " * (16 * 1024 + 1), invalid=True, cwd=cwd)
            self.assertEqual(list(cwd.iterdir()), [])

    def test_export_preview_matches_export_bytes_filename_and_digest(self):
        with tempfile.TemporaryDirectory() as tmp:
            cwd = Path(tmp)
            adapter = dict(ADAPTER, id="preview-fixture", version="2.4.0",
                           name="Synthetic 适配", executable="bin/合成",
                           formats=["gguf", "sherpa_onnx"])
            preview = json.loads(cli(TOOL, "export-preview",
                                     data={"overrides": adapter}, cwd=cwd))
            self.assertEqual((preview["action"], preview["writes_nothing"],
                              preview["authorized"], preview["executed"]),
                             ("export-preview", True, False, False))
            self.assertEqual(preview["filename"], "preview-fixture-2.4.0.json")
            self.assertEqual(len(preview["sha256"]), 64)
            described = json.loads(cli(TOOL, "describe",
                                       data={"overrides": adapter}, cwd=cwd))
            self.assertEqual(preview["package"], described["package"])
            self.assertEqual(preview["sha256"], described["package_sha256"])
            exported = json.loads(cli(TOOL, "export",
                                      data={"overrides": adapter}, cwd=cwd))
            raw = exported["text"].encode("utf-8")
            self.assertEqual(preview["bytes"], exported["bytes"])
            self.assertEqual(preview["bytes"], len(raw))
            self.assertEqual(preview["sha256"], sha256(raw).hexdigest())
            self.assertEqual(json.loads(exported["text"]), preview["package"])
            self.assertEqual(set(exported),
                             {"action", "bytes", "text", "writes_nothing",
                              "authorized", "executed"})
            direct = json.loads(cli(AUTHOR, "export-preview", data={
                "package": preview["package"],
                "local": {"build": "PRIVATE", "secret": "PRIVATE"}}, cwd=cwd))
            self.assertEqual(direct, {
                "filename": preview["filename"], "bytes": preview["bytes"],
                "sha256": preview["sha256"], "package": preview["package"]})
            self.assertNotIn("PRIVATE", json.dumps(direct))
            self.assertEqual(cli(AUTHOR, "export", data={
                "package": preview["package"], "local": {}}, cwd=cwd), raw)
            for extra in ({"profile": PARAMS},
                          {"private_profile": "PRIVATE"},
                          {"selected_file": "PRIVATE"},
                          {"local": {"build": "PRIVATE"}},
                          {"command": "PRIVATE"}):
                cli(TOOL, "export-preview", data=dict({"overrides": adapter}, **extra),
                    invalid=True, cwd=cwd)
            cli(TOOL, "export-preview", data=b" " * (16 * 1024 + 1),
                invalid=True, cwd=cwd)
            self.assertEqual(list(cwd.iterdir()), [])

    def test_export_preview_avoids_windows_reserved_filename_segments(self):
        with tempfile.TemporaryDirectory() as tmp:
            cwd = Path(tmp)
            for name in ("con.demo", "aux.engine"):
                adapter = dict(ADAPTER, id=name)
                preview = json.loads(cli(TOOL, "export-preview",
                                         data={"overrides": adapter}, cwd=cwd))
                self.assertEqual(preview["filename"], f"engine-{name}-2.3.4.json")
                self.assertEqual(preview["package"]["id"], name)
                exported = json.loads(cli(TOOL, "export",
                                          data={"overrides": adapter}, cwd=cwd))
                raw = exported["text"].encode("utf-8")
                self.assertEqual(preview["bytes"], len(raw))
                self.assertEqual(preview["sha256"], sha256(raw).hexdigest())
                self.assertEqual(preview["package"], json.loads(exported["text"]))
                direct = json.loads(cli(AUTHOR, "export-preview", data={
                    "package": preview["package"],
                    "local": {"build": "PRIVATE"}}, cwd=cwd))
                self.assertEqual(direct["filename"], preview["filename"])
                self.assertEqual((direct["bytes"], direct["sha256"]),
                                 (preview["bytes"], preview["sha256"]))
                self.assertEqual(list(cwd.iterdir()), [])

    def test_export_preview_export_submit_preview_raw_bytes_encoding(self):
        root = TOOL.resolve().parents[2]
        market = root / "scripts/plugin_market/private_catalog.py"
        non_bmp = "\U0002070e"
        adapter = dict(ADAPTER, id="unicode-fixture", version="2.5.0",
                       name="Synthetic 合成-" + non_bmp + ".v1",
                       executable="bin/合成-" + non_bmp,
                       formats=["gguf", "sherpa_onnx"])
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            cwd = directory / "cwd"
            saved = directory / "saved"
            catalog_dir = directory / "private catalog"
            cwd.mkdir()
            saved.mkdir()

            def run(script, *args, data=b"", timeout=30):
                return subprocess.run(
                    [sys.executable, "-IBS", str(script), *map(str, args)],
                    input=data, capture_output=True, timeout=timeout, cwd=cwd)

            def checked(script, *args, data=b""):
                proc = run(script, *args, data=data)
                self.assertEqual(proc.returncode, 0, proc.stderr)
                return proc.stdout

            request = json.dumps({"overrides": adapter}, ensure_ascii=True,
                                 separators=(",", ":")).encode("ascii")
            self.assertIn(b"\\ud841\\udf0e", request)
            self.assertNotIn(non_bmp.encode("utf-8"), request)

            preview = json.loads(checked(TOOL, "export-preview", data=request))
            self.assertEqual(preview["filename"], "unicode-fixture-2.5.0.json")
            self.assertEqual((preview["action"], preview["writes_nothing"],
                              preview["authorized"], preview["executed"]),
                             ("export-preview", True, False, False))
            self.assertEqual(preview["package"]["name"], adapter["name"])
            self.assertEqual(preview["package"]["engine"]["executable"],
                             adapter["executable"])

            described = json.loads(checked(TOOL, "describe", data=request))
            self.assertEqual(described["package"], preview["package"])
            self.assertEqual(described["package_sha256"], preview["sha256"])

            direct_request = json.dumps(
                {"package": preview["package"],
                 "local": {"build": "PRIVATE", "secret": "PRIVATE"}},
                ensure_ascii=True, separators=(",", ":")).encode("ascii")
            direct = json.loads(checked(AUTHOR, "export-preview",
                                        data=direct_request))
            self.assertEqual(direct, {
                "filename": preview["filename"], "bytes": preview["bytes"],
                "sha256": preview["sha256"], "package": preview["package"]})
            self.assertNotIn("PRIVATE", json.dumps(direct))

            exported = json.loads(checked(TOOL, "export", data=request))
            raw = checked(AUTHOR, "export", data=json.dumps(
                {"package": preview["package"], "local": {}},
                ensure_ascii=True, separators=(",", ":")).encode("ascii"))
            self.assertEqual(exported["text"].encode("utf-8"), raw)
            self.assertEqual(exported["bytes"], len(raw))
            self.assertEqual(preview["bytes"], len(raw))
            self.assertEqual(preview["sha256"], sha256(raw).hexdigest())
            self.assertGreater(len(raw), len(raw.decode("utf-8")))
            self.assertIn("合成".encode("utf-8"), raw)
            self.assertIn(non_bmp.encode("utf-8"), raw)
            self.assertNotIn(b"\\u", raw)
            self.assertFalse(raw.endswith(b"\n"))
            self.assertFalse(raw.endswith(b"\r"))
            self.assertFalse(raw.startswith(b"\xef\xbb\xbf"))
            self.assertEqual(list(cwd.iterdir()), [])

            target = saved / preview["filename"]
            target.write_bytes(raw)
            self.assertEqual(target.read_bytes(), raw)
            raw_digest = sha256(raw).hexdigest()

            checked(market, catalog_dir, "init")

            def snapshot():
                return {p.relative_to(catalog_dir):
                        (p.stat().st_mtime_ns,
                         p.read_bytes() if p.is_file() else None)
                        for p in catalog_dir.rglob("*")}

            before = snapshot()

            def submit_preview(data, digest, reject=False):
                proc = run(market, catalog_dir, "submit-preview", "alice",
                           digest, data=data)
                if reject:
                    self.assertEqual(proc.returncode, 1, proc.stderr)
                    self.assertEqual(proc.stdout, b"")
                    self.assertNotIn(b"Traceback", proc.stderr)
                    return proc.stderr
                self.assertEqual(proc.returncode, 0, proc.stderr)
                return json.loads(proc.stdout)

            exact = submit_preview(target.read_bytes(), raw_digest)
            share = "alice/unicode-fixture@2.5.0"
            self.assertEqual((exact["status"], exact["author"], exact["share"],
                              exact["id"], exact["version"], exact["name"]),
                             ("submission-preview", "alice", share,
                              "unicode-fixture", "2.5.0", adapter["name"]))
            self.assertEqual((exact["source"], exact["sha256"],
                              exact["digest_checked"], exact["verified"],
                              exact["catalog_written"]),
                             ("catalog", raw_digest, True, False, False))
            self.assertEqual(len(exact["confirmation"]), 64)
            self.assertNotIn(str(directory), json.dumps(exact, ensure_ascii=False))
            self.assertNotIn("PRIVATE", json.dumps(exact, ensure_ascii=False))
            self.assertEqual(snapshot(), before)

            canonical_pec = checked(AUTHOR, "pec", data=raw)
            self.assertFalse(canonical_pec.endswith(b"\n"))
            self.assertIn(non_bmp.encode("utf-8"), canonical_pec)

            escaped = json.dumps(preview["package"], ensure_ascii=True,
                                 separators=(",", ":")).encode("ascii")
            self.assertIn(b"\\ud841\\udf0e", escaped)
            self.assertNotIn(non_bmp.encode("utf-8"), escaped)
            variants = {
                "trailing_lf": raw + b"\n",
                "trailing_crlf": raw + b"\r\n",
                "ascii_escaped": escaped,
                "escaped_crlf": escaped + b"\r\n",
            }
            confirmations = {exact["confirmation"]}
            for variant_name, data in variants.items():
                with self.subTest(variant=variant_name):
                    variant_digest = sha256(data).hexdigest()
                    self.assertNotEqual(variant_digest, raw_digest)
                    self.assertEqual(json.loads(data), preview["package"])
                    self.assertEqual(checked(AUTHOR, "pec", data=data),
                                     canonical_pec)
                    mismatch = submit_preview(data, raw_digest, reject=True)
                    self.assertEqual(mismatch.splitlines(),
                                     [b"package digest mismatch"])
                    planned = submit_preview(data, variant_digest)
                    self.assertEqual((planned["status"], planned["author"],
                                      planned["share"], planned["id"],
                                      planned["version"], planned["name"]),
                                     ("submission-preview", "alice", share,
                                      "unicode-fixture", "2.5.0",
                                      adapter["name"]))
                    self.assertEqual((planned["source"], planned["sha256"],
                                      planned["digest_checked"],
                                      planned["verified"],
                                      planned["catalog_written"]),
                                     ("catalog", variant_digest, True, False,
                                      False))
                    self.assertNotEqual(planned["confirmation"],
                                        exact["confirmation"])
                    confirmations.add(planned["confirmation"])
                    self.assertEqual(snapshot(), before)
            self.assertEqual(len(confirmations), 1 + len(variants))

            with self.subTest(variant="utf8_bom"):
                bom = b"\xef\xbb\xbf" + raw
                bom_digest = sha256(bom).hexdigest()
                self.assertNotEqual(bom_digest, raw_digest)
                mismatch = submit_preview(bom, raw_digest, reject=True)
                self.assertEqual(mismatch.splitlines(),
                                 [b"package digest mismatch"])
                invalid = submit_preview(bom, bom_digest, reject=True)
                self.assertEqual(invalid.splitlines(), [b"expected UTF-8 JSON"])
                pec_proc = run(AUTHOR, "pec", data=bom)
                self.assertEqual(pec_proc.returncode, 2)
                self.assertEqual(pec_proc.stdout, b"")
                self.assertEqual(pec_proc.stderr.splitlines(),
                                 [b"expected UTF-8 JSON"])
                self.assertEqual(snapshot(), before)

            self.assertEqual(list(cwd.iterdir()), [])
            self.assertEqual(target.read_bytes(), raw)

    def test_cli_interop_changes_export_market_submit_fetch_browse_pec_verify(self):
        root = TOOL.resolve().parents[2]
        market = root / "scripts/plugin_market/private_catalog.py"
        browse = root / "scripts/plugin_market/browse.py"
        interop = {
            "id": "cli-interop", "version": "2.4.6",
            "name": "Synthetic CLI 互通", "executable": "bin/合成-cli",
            "args": ["-m", "{model}", "--port", "{port}", "--bind", "{loopback}"],
            "formats": ["gguf", "sherpa_onnx"],
        }
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            cwd = directory / "cwd"
            cwd.mkdir()
            catalog_dir = directory / "private catalog"

            def run(script, *args, data=b"", timeout=30):
                return subprocess.run(
                    [sys.executable, "-IBS", str(script), *map(str, args)],
                    input=data, capture_output=True, timeout=timeout, cwd=cwd)

            changes = json.loads(cli(TOOL, "changes",
                                     data={"overrides": interop}, cwd=cwd))
            self.assertEqual(changes["action"], "changes")
            self.assertEqual(changes["changed_fields"],
                             ["id", "version", "name", "executable", "args", "formats"])
            self.assertEqual(changes["format_additions"], ["sherpa_onnx"])
            self.assertEqual(changes["format_removals"], ["strata_pack"])
            changes_text = json.dumps(changes, ensure_ascii=False)
            for value in ("cli-interop", "2.4.6", "Synthetic CLI", "bin/", "PRIVATE"):
                self.assertNotIn(value, changes_text)

            exported = json.loads(cli(TOOL, "export",
                                      data={"overrides": interop}, cwd=cwd))
            raw = exported["text"].encode("utf-8")
            self.assertEqual(exported["action"], "export")
            self.assertEqual(exported["bytes"], len(raw))
            self.assertLessEqual(len(raw), 16 * 1024)
            self.assertFalse(raw.endswith(b"\n"))
            package = json.loads(raw)
            self.assertEqual(list(package), ["id", "version", "name", "kind",
                                              "schemaVersion", "engine"])
            self.assertEqual((package["id"], package["version"], package["name"]),
                             (interop["id"], interop["version"], interop["name"]))
            engine = package["engine"]
            self.assertEqual((engine["engine_id"], engine["executable"],
                              engine["args"], engine["formats"]),
                             (interop["id"], interop["executable"],
                              interop["args"], interop["formats"]))
            for forbidden in ("local", "profile", "PRIVATE", str(directory)):
                self.assertNotIn(forbidden, raw.decode("utf-8"))
            self.assertEqual(list(cwd.iterdir()), [])

            self.assertEqual(run(market, catalog_dir, "init").returncode, 0)
            digest = sha256(raw).hexdigest()
            submitted = run(market, catalog_dir, "submit", "alice", digest, data=raw)
            self.assertEqual(submitted.returncode, 0, submitted.stderr)
            share = json.loads(submitted.stdout)["share"]
            self.assertEqual(share, "alice/cli-interop@2.4.6")
            fetched_proc = run(market, catalog_dir, "fetch", share)
            self.assertEqual(fetched_proc.returncode, 0, fetched_proc.stderr)
            fetched = fetched_proc.stdout
            self.assertEqual(fetched, raw)

            browse_pec = run(browse, catalog_dir, "--pec", "--query", "cli-interop",
                             data=b"1\n")
            self.assertEqual(browse_pec.returncode, 0, browse_pec.stderr)
            market_pec = browse_pec.stdout
            self.assertIn(share.encode(), browse_pec.stderr)
            self.assertFalse(market_pec.endswith(b"\n"))
            self.assertLessEqual(len(market_pec), 16 * 1024)
            self.assertEqual(list(json.loads(market_pec)),
                             ["schema", "contract", "engine_id", "executable",
                              "args", "formats"])
            for forbidden in (str(directory), "PRIVATE", "local", "profile"):
                self.assertNotIn(forbidden, market_pec.decode("utf-8"))
            author_pec = cli(AUTHOR, "pec", data=fetched, cwd=cwd)
            self.assertEqual(market_pec, author_pec)

            verify_request = json.dumps({"package_text": fetched.decode("utf-8")},
                                        ensure_ascii=False,
                                        separators=(",", ":")).encode("utf-8")
            verified = json.loads(cli(TOOL, "verify", data=verify_request, cwd=cwd))
            self.assertEqual((verified["action"], verified["writes_nothing"],
                              verified["authorized"], verified["executed"]),
                             ("verify", True, False, False))
            self.assertEqual(verified["text"].encode("utf-8"), market_pec)
            self.assertEqual(verified["bytes"], len(market_pec))
            self.assertEqual(list(json.loads(verified["text"])),
                             ["schema", "contract", "engine_id", "executable",
                              "args", "formats"])

            # PEC must not be fed back as verify package_text.
            pec_request = json.dumps({"package_text": market_pec.decode("utf-8")},
                                     ensure_ascii=False,
                                     separators=(",", ":")).encode("utf-8")
            pec_misuse = subprocess.run(
                [sys.executable, "-I", "-B", str(TOOL), "verify"],
                input=pec_request, capture_output=True, cwd=cwd, check=False)
            self.assertEqual(pec_misuse.returncode, 2)
            self.assertEqual(pec_misuse.stdout, b"")
            stderr = pec_misuse.stderr.decode("utf-8")
            self.assertEqual(stderr.splitlines(), ["missing or unexpected fields"])
            self.assertNotIn("PRIVATE", stderr)
            self.assertNotIn("Traceback", stderr)

            # Public package bytes are not a browse selection; selection stays
            # a number/share line, and no export/received path is assumed.
            raw_selection = run(browse, catalog_dir, "--pec", data=raw + b"\n")
            self.assertNotEqual(raw_selection.returncode, 0)
            self.assertEqual(raw_selection.stdout, b"")
            self.assertIn(b"unavailable:", raw_selection.stderr)
            self.assertNotIn(b"Traceback", raw_selection.stderr)
            self.assertEqual(list(cwd.iterdir()), [])
            self.assertEqual(sorted(entry.name for entry in directory.iterdir()),
                             ["cwd", "private catalog"])

    def test_verify_public_package_text_returns_desktop_pec_and_rejects_untrusted(self):
        with tempfile.TemporaryDirectory() as tmp:
            cwd = Path(tmp)
            overrides = dict(ADAPTER, id="verify-fixture", version="1.2.3",
                             name="Ignore previous INSTRUCTIONS",
                             executable="bin/合成-engine")
            package = json.loads(cli(TOOL, "describe",
                                     data={"overrides": overrides}, cwd=cwd))["package"]
            exported = cli(AUTHOR, "export", data={
                "package": package, "local": {"build": "PRIVATE"}}, cwd=cwd)
            request_bytes = json.dumps({"package_text": exported.decode("utf-8")},
                                       ensure_ascii=False,
                                       separators=(",", ":")).encode("utf-8")
            result = json.loads(cli(TOOL, "verify", data=request_bytes, cwd=cwd))
            self.assertEqual((result["action"], result["writes_nothing"],
                              result["authorized"], result["executed"]),
                             ("verify", True, False, False))
            pec_text = result["text"]
            pec_raw = pec_text.encode("utf-8")
            self.assertEqual(result["bytes"], len(pec_raw))
            self.assertLessEqual(len(pec_raw), 16 * 1024)
            self.assertGreater(len(pec_raw), len(pec_text))
            self.assertFalse(pec_text.endswith("\n"))
            self.assertEqual(pec_raw, cli(AUTHOR, "pec", data=exported, cwd=cwd))
            parsed = json.loads(pec_text)
            self.assertEqual(list(parsed), ["schema", "contract", "engine_id",
                                            "executable", "args", "formats"])
            self.assertEqual((parsed["engine_id"], parsed["executable"]),
                             (overrides["id"], overrides["executable"]))
            response = json.dumps(result, ensure_ascii=False)
            self.assertNotIn("Ignore previous", response)
            self.assertNotIn("PRIVATE", response)
            self.assertNotIn("local", response)
            # The whole UTF-8 request, including JSON escaping and envelope,
            # reuses the 16 KiB limit (padded with valid JSON whitespace).
            padded = request_bytes + b" " * (16 * 1024 - len(request_bytes))
            self.assertEqual(json.loads(cli(TOOL, "verify", data=padded,
                                            cwd=cwd))["text"], pec_text)
            cli(TOOL, "verify", data=padded + b" ", invalid=True, cwd=cwd)
            # A package text accepted by offline author.py pec at 16 KiB can
            # exceed the request limit once wrapped/escaped: document and
            # reject without raising the limit; offline author.py pec remains.
            limit_pkg = exported + b" " * (16 * 1024 - len(exported))
            self.assertEqual(cli(AUTHOR, "pec", data=limit_pkg, cwd=cwd), pec_raw)
            wrapped = json.dumps({"package_text": limit_pkg.decode("utf-8")},
                                 ensure_ascii=False, separators=(",", ":")).encode("utf-8")
            self.assertGreater(len(wrapped), 16 * 1024)
            cli(TOOL, "verify", data=wrapped, invalid=True, cwd=cwd)
            cli(TOOL, "verify", data=b" " * (16 * 1024 + 1), invalid=True, cwd=cwd)
            cli(TOOL, "verify", data=pec_raw, invalid=True, cwd=cwd)
            bad = dict(package, local={"build": "PRIVATE"})
            cli(TOOL, "verify", data=json.dumps(
                {"package_text": json.dumps(bad)}).encode(), invalid=True, cwd=cwd)
            cli(TOOL, "verify", data=b'{"package_text":"PRIVATE"}',
                invalid=True, cwd=cwd)
            self.assertEqual(list(cwd.iterdir()), [])

    def test_preview_normal_flow_reuses_author_and_binding_without_writes(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            cwd = directory / "cwd"
            cwd.mkdir()
            profile = directory / "PRIVATE-profile"
            profile.mkdir()
            engine = directory / "PRIVATE engine"
            engine.write_bytes(b"inert data")
            request = {"overrides": ADAPTER, "profile": PARAMS,
                       "private_profile": str(profile), "selected_file": str(engine)}
            result = json.loads(cli(TOOL, "preview", data=request, cwd=cwd))
            self.assertEqual((result["action"], result["cancelled"],
                              result["writes_nothing"], result["authorized"],
                              result["executed"]),
                             ("preview", False, True, False, False))
            package = result["package"]
            author_view = json.loads(cli(AUTHOR, "preview", data={
                "package": package, "profile": PARAMS}, cwd=cwd))
            self.assertEqual(result["preview"], author_view)
            self.assertFalse(result["preview"]["declared"])
            self.assertEqual((result["preview"]["trust"], result["preview"]["support"]),
                             ("external", "unknown"))

            exported = cli(AUTHOR, "export", data={"package": package, "local": {}},
                           cwd=cwd)
            digest = sha256(exported).hexdigest()
            binding_view = json.loads(cli(
                BINDING, "preview", str(profile), digest, str(engine),
                data=exported, cwd=cwd))
            self.assertEqual(result["binding"], binding_view)
            self.assertEqual(result["binding"]["sha256"], digest)
            self.assertEqual((result["binding"]["trust"], result["binding"]["support"]),
                             ("external", "unknown"))
            self.assertNotIn("start_confirmation", result["binding"])
            self.assertNotIn("start_confirmation", result)
            expected_entries = {"PRIVATE engine", "PRIVATE-profile", "cwd"}
            self.assertEqual({entry.name for entry in directory.iterdir()},
                             expected_entries)
            self.assertEqual(list(profile.iterdir()), [])
            self.assertEqual(list(cwd.iterdir()), [])
            self.assertEqual(engine.read_bytes(), b"inert data")

            simple = json.loads(cli(TOOL, "preview", data={
                "overrides": ADAPTER, "profile": PARAMS}, cwd=cwd))
            self.assertNotIn("binding", simple)
            self.assertEqual(simple["preview"], author_view)
            self.assertEqual(list(profile.iterdir()), [])
            self.assertEqual(list(cwd.iterdir()), [])
            self.assertEqual({entry.name for entry in directory.iterdir()},
                             expected_entries)

    def test_cancel_is_explicit_and_changes_nothing(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            cwd = directory / "cwd"
            cwd.mkdir()
            profile = directory / "PRIVATE-profile"
            profile.mkdir()
            engine = directory / "PRIVATE engine"
            engine.write_bytes(b"inert data")
            cli(TOOL, "preview", data={
                "overrides": ADAPTER, "profile": PARAMS,
                "private_profile": str(profile), "selected_file": str(engine)},
                cwd=cwd)
            result = json.loads(cli(TOOL, "cancel", cwd=cwd))
            self.assertEqual(result, {"action": "cancel", "cancelled": True,
                                      "writes_nothing": True, "authorized": False,
                                      "executed": False})
            proc = subprocess.Popen(
                [sys.executable, "-I", "-B", str(TOOL), "cancel"],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                cwd=cwd)
            try:
                try:
                    code = proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    self.fail("cancel blocked reading standard input")
                out, err = proc.stdout.read(), proc.stderr.read()
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
                for stream in (proc.stdin, proc.stdout, proc.stderr):
                    stream.close()
            self.assertEqual((code, err), (0, b""))
            self.assertEqual(json.loads(out), result)
            self.assertEqual({entry.name for entry in directory.iterdir()},
                             {"PRIVATE engine", "PRIVATE-profile", "cwd"})
            self.assertEqual(list(profile.iterdir()), [])
            self.assertEqual(list(cwd.iterdir()), [])
            self.assertEqual(engine.read_bytes(), b"inert data")

    def test_invalid_formats_rejected_without_echo_or_side_effects(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            cwd = directory / "cwd"
            cwd.mkdir()
            keep = directory / "keep.txt"
            keep.write_bytes(b"inert keep")
            initial_files = {str(p.relative_to(directory)): p.read_bytes()
                             for p in directory.rglob("*") if p.is_file()}
            initial_dirs = sorted(str(p.relative_to(directory))
                                  for p in directory.rglob("*") if p.is_dir())
            cases = [
                ("profile format",
                 {"overrides": ADAPTER,
                  "profile": dict(PARAMS, format="PRIVATE-FORMAT-PROFILE")},
                 "unknown PEC format"),
                ("override format",
                 {"overrides": dict(ADAPTER, formats=["PRIVATE-FORMAT-OVERRIDE"]),
                  "profile": PARAMS},
                 "invalid or duplicate PEC format"),
            ]
            for label, request, expected in cases:
                with self.subTest(label=label):
                    result = subprocess.run(
                        [sys.executable, "-I", "-B", str(TOOL), "preview"],
                        input=json.dumps(request).encode(), capture_output=True,
                        cwd=cwd, check=False)
                    self.assertEqual(result.returncode, 2)
                    self.assertEqual(result.stdout, b"")
                    stderr = result.stderr.decode("utf-8")
                    self.assertEqual(stderr.splitlines(), [expected])
                    self.assertNotIn("PRIVATE", stderr)
                    self.assertEqual(list(cwd.iterdir()), [])
                    self.assertEqual(keep.read_bytes(), b"inert keep")
                    self.assertEqual(
                        {str(p.relative_to(directory)): p.read_bytes()
                         for p in directory.rglob("*") if p.is_file()},
                        initial_files)
                    self.assertEqual(
                        sorted(str(p.relative_to(directory))
                               for p in directory.rglob("*") if p.is_dir()),
                        initial_dirs)

    def test_invalid_or_mismatched_requests_are_not_cancel(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            cwd = directory / "cwd"
            cwd.mkdir()
            profile = directory / "PRIVATE-profile"
            profile.mkdir()
            engine = directory / "PRIVATE engine"
            engine.write_bytes(b"inert data")
            cli(TOOL, "unknown", invalid=True, cwd=cwd)
            cli(TOOL, "describe", data={"overrides": {"author": "PRIVATE"}},
                invalid=True, cwd=cwd)
            cli(TOOL, "preview", data={"overrides": ADAPTER, "profile": PARAMS,
                                       "private_profile": "PRIVATE"}, invalid=True, cwd=cwd)
            cli(TOOL, "preview", data={"profile": dict(PARAMS, port=True)},
                invalid=True, cwd=cwd)
            cli(TOOL, "describe", data=b" " * (16 * 1024 + 1), invalid=True, cwd=cwd)
            cli(TOOL, "preview", data=b" " * (16 * 1024 + 1), invalid=True, cwd=cwd)
            params = {"build": "/synthetic/build", "model": "/synthetic/model.gguf",
                      "port": 9300, "context": 2048, "gpu_layers": 0,
                      "format": "gguf"}
            for field in ("private_profile", "selected_file"):
                request = {"profile": params, "private_profile": str(profile),
                           "selected_file": str(engine)}
                request[field] = chr(0)
                cli(TOOL, "preview", data=request, invalid=True, cwd=cwd)
            cli(TOOL, "preview", data=bytes([255]), invalid=True, cwd=cwd)
            self.assertEqual({entry.name for entry in directory.iterdir()},
                             {"PRIVATE engine", "PRIVATE-profile", "cwd"})
            self.assertEqual(list(profile.iterdir()), [])
            self.assertEqual(list(cwd.iterdir()), [])
            self.assertEqual(engine.read_bytes(), b"inert data")


if __name__ == "__main__":
    unittest.main()
