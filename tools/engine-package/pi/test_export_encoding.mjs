/**
 * Isolated synthetic check of the real Pi author extension handler for
 * export-preview -> export with Chinese + non-BMP characters.
 *
 * Imports only the extension module, supplies an in-process registerTool stub,
 * and compares the real handler output with existing pi_author.py/author.py
 * CLIs. No Pi runtime, plugin engine, network, credentials or user files are used.
 */
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import extension from "./plinth-author-extension.js";

const HERE = dirname(fileURLToPath(import.meta.url));
const PI_AUTHOR = resolve(HERE, "..", "pi_author.py");
const AUTHOR = resolve(HERE, "..", "author.py");
const PYTHON = process.platform === "win32" ? "python" : "python3";
const CHINESE = "合成";
const NON_BMP = "\u{2070e}";
const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");

const adapter = {
  id: "ext-unicode-fixture",
  version: "2.7.0",
  name: "Synthetic " + CHINESE + "-" + NON_BMP + ".v1",
  executable: "bin/" + CHINESE + "-" + NON_BMP,
  args: ["-m", "{model}", "--port", "{port}"],
  formats: ["gguf", "sherpa_onnx"],
};

const registered = new Map();
extension({
  registerTool(definition) {
    assert.equal(definition.name, "plinth_author");
    assert.ok(!registered.has(definition.name), "tool registered twice");
    registered.set(definition.name, definition);
  },
  on() { throw new Error("unexpected event subscription"); },
  registerCommand() { throw new Error("unexpected command registration"); },
  exec() { throw new Error("pi.exec must not be used"); },
});
const tool = registered.get("plinth_author");
assert.ok(tool, "plinth_author tool registered");
assert.deepEqual(tool.parameters.properties.action.enum, [
  "describe", "templates", "changes", "preview", "pec", "export",
  "export-preview", "verify", "cancel",
]);
assert.equal(tool.parameters.additionalProperties, false);
for (const key of ["private_profile", "selected_file", "command", "local"]) {
  assert.ok(!(key in tool.parameters.properties), key);
}

const root = mkdtempSync(join(tmpdir(), "plinth-pi-export-encoding-"));
try {
  const privateDir = join(root, "PRIVATE-dir");
  mkdirSync(privateDir);
  const privateFile = join(privateDir, "PRIVATE-selected");
  writeFileSync(privateFile, "inert private fixture");
  const sentinel = "PRIVATE-secret-" + CHINESE + "-" + NON_BMP;
  const beforeDir = readdirSync(privateDir).sort();

  const previewResult = await tool.execute(
    "unicode-preview", { action: "export-preview", overrides: adapter });
  assert.equal(previewResult.isError, undefined);
  assert.equal(previewResult.content.length, 1);
  assert.equal(previewResult.content[0].type, "text");
  const preview = JSON.parse(previewResult.content[0].text);
  assert.deepEqual(previewResult.details, preview);
  assert.equal(preview.action, "export-preview");
  assert.equal(preview.filename, "ext-unicode-fixture-2.7.0.json");
  assert.equal(preview.writes_nothing, true);
  assert.equal(preview.authorized, false);
  assert.equal(preview.executed, false);
  assert.equal(preview.package.name, adapter.name);
  assert.equal(preview.package.engine.executable, adapter.executable);
  assert.ok(!JSON.stringify(previewResult).includes("PRIVATE"));

  const exportResult = await tool.execute(
    "unicode-export", { action: "export", overrides: adapter });
  assert.equal(exportResult.isError, undefined);
  assert.equal(exportResult.content.length, 1);
  assert.equal(exportResult.content[0].type, "text");
  const exportText = exportResult.content[0].text;
  const exportBytes = Buffer.byteLength(exportText, "utf8");
  assert.deepEqual(exportResult.details, {
    action: "export", bytes: exportBytes, writes_nothing: true,
    authorized: false, executed: false,
  });
  assert.ok(exportBytes > exportText.length);
  assert.ok(exportText.includes(CHINESE));
  assert.ok(exportText.includes(NON_BMP));
  assert.ok(!exportText.includes("\\u"));
  assert.ok(!exportText.includes("PRIVATE"));
  assert.ok(!exportText.endsWith("\n"));
  const exportSha = sha256(Buffer.from(exportText, "utf8"));
  assert.equal(preview.bytes, exportBytes);
  assert.equal(preview.sha256, exportSha);
  assert.deepEqual(preview.package, JSON.parse(exportText));
  assert.ok(!JSON.stringify(exportResult).includes("PRIVATE"));

  const piPreviewRun = spawnSync(PYTHON, ["-IBS", PI_AUTHOR, "export-preview"], {
    input: JSON.stringify({ overrides: adapter }), encoding: null, timeout: 15000,
  });
  assert.equal(piPreviewRun.status, 0, String(piPreviewRun.stderr));
  const piPreview = JSON.parse(piPreviewRun.stdout.toString("utf8"));
  assert.deepEqual(piPreview, preview);
  assert.equal(piPreview.bytes, exportBytes);
  assert.equal(piPreview.sha256, exportSha);

  const piExportRun = spawnSync(PYTHON, ["-IBS", PI_AUTHOR, "export"], {
    input: JSON.stringify({ overrides: adapter }), encoding: null, timeout: 15000,
  });
  assert.equal(piExportRun.status, 0, String(piExportRun.stderr));
  const piExport = JSON.parse(piExportRun.stdout.toString("utf8"));
  assert.equal(piExport.text, exportText);
  assert.equal(piExport.bytes, exportBytes);

  const authorRun = spawnSync(PYTHON, ["-IBS", AUTHOR, "export"], {
    input: JSON.stringify({ package: preview.package, local: { build: "PRIVATE" } }),
    encoding: null, timeout: 15000,
  });
  assert.equal(authorRun.status, 0, String(authorRun.stderr));
  assert.ok(Buffer.isBuffer(authorRun.stdout));
  assert.ok(authorRun.stdout.equals(Buffer.from(exportText, "utf8")));
  assert.equal(sha256(authorRun.stdout), exportSha);
  assert.equal(Buffer.byteLength(authorRun.stdout), exportBytes);

  const errorCases = [
    ["private fields", {
      action: "export-preview", overrides: adapter,
      private_profile: privateDir, selected_file: privateFile,
      local: { build: sentinel }, command: sentinel,
    }, "unexpected field"],
    ["local field", {
      action: "export", overrides: adapter, local: { build: sentinel },
    }, "unexpected field"],
    ["refused preview", {
      action: "export-preview", overrides: { ...adapter, executable: "../" + sentinel },
    }, "local author tool refused the request"],
    ["refused export", {
      action: "export", overrides: { ...adapter, executable: "../" + sentinel },
    }, "local author tool refused the request"],
  ];
  for (const [index, [name, params, expected]] of errorCases.entries()) {
    const result = await tool.execute(`unicode-error-${index}-${name}`, params);
    assert.equal(result.isError, true, name);
    assert.equal(result.details.error, expected, name);
    const serialized = JSON.stringify(result);
    for (const forbidden of ["PRIVATE", sentinel, CHINESE, NON_BMP, "Traceback"]) {
      assert.ok(!serialized.includes(forbidden), `${name} echoed ${forbidden}`);
    }
    assert.ok(!result.content[0].text.includes("PRIVATE"), name);
  }
  assert.deepEqual(readdirSync(privateDir).sort(), beforeDir);
  assert.equal(readFileSync(privateFile, "utf8"), "inert private fixture");
} finally {
  rmSync(root, { recursive: true, force: true });
}

console.log("export-preview/export unicode cross-language bytes and digest: ok");
console.log("private-field errors had no echo: ok");
