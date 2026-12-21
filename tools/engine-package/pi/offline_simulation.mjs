/**
 * Offline simulation of the optional Pi extension's recorded interface.
 *
 * This is NOT a Pi runtime load: it imports only the extension module, supplies
 * an in-process stub for pi.registerTool, and calls the real pi_author.py CLI
 * with synthetic inputs. It does not touch the Orca environment, Pi settings,
 * plugins, network, credentials or user files.
 */

import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, readdirSync, rmSync, writeFileSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import extension from "./plinth-author-extension.js";

const registered = new Map();
const stub = {
  registerTool(definition) {
    assert.equal(typeof definition.name, "string");
    assert.ok(!registered.has(definition.name), "tool registered twice");
    registered.set(definition.name, definition);
  },
  on() { throw new Error("unexpected event subscription"); },
  registerCommand() { throw new Error("unexpected command registration"); },
  exec() { throw new Error("pi.exec must not be used by this offline simulation"); },
};
extension(stub);
assert.deepEqual([...registered.keys()], ["plinth_author"]);
const tool = registered.get("plinth_author");
assert.equal(tool.parameters.additionalProperties, false);
assert.ok(!("private_profile" in tool.parameters.properties));
assert.ok(!("selected_file" in tool.parameters.properties));
assert.deepEqual(tool.parameters.properties.action.enum, ["describe", "preview", "cancel"]);
assert.deepEqual(tool.parameters.properties.overrides.properties.formats.items.enum,
  ["gguf", "strata_pack", "basalt_pack", "sherpa_onnx"]);
assert.equal(tool.parameters.properties.overrides.additionalProperties, false);
assert.equal(tool.parameters.properties.profile.additionalProperties, false);
const source = readFileSync(new URL("./plinth-author-extension.js", import.meta.url), "utf8");
assert.ok(!/shell:\s*true/.test(source));
assert.ok(!/(?:exec|execFile|execFileSync|execSync|fork)\s*\(/.test(source));
assert.ok(/spawn\(PYTHON, \["-IBS", AUTHOR, action\]/.test(source));
const envKeys = [...new Set([...source.matchAll(/process\.env\.([A-Za-z0-9_]+)/g)].map((m) => m[1]))].sort();
assert.deepEqual(envKeys, ["PATH", "PATHEXT", "SystemRoot", "TEMP", "TMP", "WINDIR"]);

const adapter = {
  id: "synthetic-adapter",
  version: "2.3.4",
  name: "Synthetic Adapter",
  executable: "bin/synthetic-adapter",
  args: ["-m", "{model}", "--port", "{port}"],
  formats: ["gguf"],
};
const profile = {
  build: "/synthetic/build",
  model: "/synthetic/model.gguf",
  port: 9300,
  format: "basalt_pack",
};

function parseSuccess(result) {
  assert.ok(!result.isError, JSON.stringify(result));
  assert.equal(result.content[0].type, "text");
  return JSON.parse(result.content[0].text);
}

const root = mkdtempSync(join(tmpdir(), "plinth-pi-offline-"));
try {
  const sentinelDir = join(root, "PRIVATE-dir");
  mkdirSync(sentinelDir);
  const sentinel = join(sentinelDir, "PRIVATE-selected");
  writeFileSync(sentinel, "inert data");
  const before = {
    root: readdirSync(root).sort(),
    dir: readdirSync(sentinelDir).sort(),
    bytes: readFileSync(sentinel, "utf8"),
  };

  const described = parseSuccess(await tool.execute(
    "describe-1", { action: "describe", overrides: adapter }));
  assert.equal(described.action, "describe");
  assert.equal(described.writes_nothing, true);
  assert.equal(described.authorized, false);
  assert.equal(described.executed, false);
  assert.equal(described.package.id, adapter.id);
  assert.equal(described.description.engine_id, adapter.id);
  assert.deepEqual(described.description.args, adapter.args);
  assert.equal(described.description_sha256.length, 64);

  const previewed = parseSuccess(await tool.execute(
    "preview-1", { action: "preview", overrides: adapter, profile }));
  assert.equal(previewed.action, "preview");
  assert.equal(previewed.cancelled, false);
  assert.equal(previewed.writes_nothing, true);
  assert.equal(previewed.authorized, false);
  assert.equal(previewed.executed, false);
  assert.equal(previewed.preview.declared, false);
  assert.equal(previewed.preview.trust, "external");
  assert.equal(previewed.preview.support, "unknown");
  assert.ok(!("binding" in previewed));
  assert.ok(!("start_confirmation" in previewed));

  const cancelled = parseSuccess(await tool.execute("cancel-1", { action: "cancel" }));
  assert.deepEqual(cancelled, {
    action: "cancel", cancelled: true, writes_nothing: true,
    authorized: false, executed: false,
  });

  const rejected = [
    ["unknown action", { action: "import" }, "unknown action"],
    ["private profile", {
      action: "preview", overrides: adapter, profile,
      private_profile: sentinelDir, selected_file: sentinel,
    }, "unexpected field"],
    ["selected file", { action: "delete", selected_file: sentinel }, "unknown action"],
    ["cancel extra", { action: "cancel", overrides: adapter }, "unexpected field"],
    ["missing profile", { action: "preview", overrides: adapter }, "missing profile"],
    ["command field", {
      action: "describe", overrides: adapter, command: "PRIVATE",
    }, "unexpected field"],
    ["override extra", {
      action: "describe", overrides: { ...adapter, author: "PRIVATE" },
    }, "unexpected field"],
    ["oversized override", {
      action: "describe", overrides: { ...adapter, name: "x".repeat(17 * 1024) },
    }, "request exceeds 16 KiB"],
    ["profile extra", {
      action: "preview", overrides: adapter,
      profile: { ...profile, selected_file: sentinel },
    }, "unexpected field"],
    ["profile command", {
      action: "preview", overrides: adapter,
      profile: { ...profile, env: { PATH: sentinelDir } },
    }, "unexpected field"],
  ];
  for (const [name, params, expected] of rejected) {
    const result = await tool.execute(name, params);
    assert.equal(result.isError, true, name);
    assert.equal(result.details.error, expected, name);
    assert.ok(!result.content[0].text.includes("PRIVATE"), name);
  }

  const refused = await tool.execute("refused-1", {
    action: "preview", overrides: adapter, profile: { ...profile, port: true },
  });
  assert.equal(refused.isError, true);
  assert.equal(refused.details.error, "local author tool refused the request");
  assert.ok(!refused.content[0].text.includes("PRIVATE"));
  assert.ok(!refused.content[0].text.includes("Traceback"));
  assert.ok(!refused.content[0].text.includes("true"));

  const aborted = await tool.execute(
    "abort-1", { action: "cancel" }, AbortSignal.abort());
  assert.equal(aborted.isError, true);
  assert.equal(aborted.details.error, "local author tool cancelled");

  assert.deepEqual(readdirSync(root).sort(), before.root);
  assert.deepEqual(readdirSync(sentinelDir).sort(), before.dir);
  assert.equal(readFileSync(sentinel, "utf8"), before.bytes);
  console.log("offline simulation (no Pi runtime, no plugin load): ok");
  console.log("registered tools:", [...registered.keys()].join(","));
  console.log(`describe/preview/cancel, ${rejected.length} rejected requests and abort/refusal paths passed against real pi_author.py`);
} finally {
  rmSync(root, { recursive: true, force: true });
}
