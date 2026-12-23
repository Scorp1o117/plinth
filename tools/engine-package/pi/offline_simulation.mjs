/**
 * Offline simulation of the optional Pi extension's recorded interface.
 *
 * This is NOT a Pi runtime load: it imports only the extension module, supplies
 * an in-process stub for pi.registerTool, and calls the real pi_author.py CLI
 * with synthetic inputs. It does not touch the Orca environment, Pi settings,
 * plugins, network, credentials or user files.
 */

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, mkdirSync, readdirSync, rmSync, writeFileSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import extension from "./plinth-author-extension.js";

const AUTHOR = resolve(dirname(fileURLToPath(import.meta.url)), "..", "author.py");
const PYTHON = process.platform === "win32" ? "python" : "python3";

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
assert.deepEqual(tool.parameters.properties.action.enum,
  ["describe", "templates", "changes", "preview", "pec", "export", "export-preview", "verify", "cancel"]);
assert.equal(tool.parameters.properties.overrides.properties.formats.items.enum, undefined);
assert.equal(tool.parameters.properties.profile.properties.format.enum, undefined);
assert.equal(tool.parameters.properties.overrides.additionalProperties, false);
assert.equal(tool.parameters.properties.profile.additionalProperties, false);
const source = readFileSync(new URL("./plinth-author-extension.js", import.meta.url), "utf8");
assert.ok(!/gguf|strata_pack|basalt_pack|sherpa_onnx/.test(source));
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

  const templatesResult = await tool.execute("templates-1", { action: "templates" });
  assert.equal(templatesResult.isError, undefined);
  assert.equal(templatesResult.content.length, 1);
  assert.equal(templatesResult.content[0].type, "text");
  const listed = JSON.parse(templatesResult.content[0].text);
  assert.deepEqual(templatesResult.details, listed);
  assert.equal(listed.action, "templates");
  assert.equal(listed.writes_nothing, true);
  assert.equal(listed.authorized, false);
  assert.equal(listed.executed, false);
  assert.ok(Array.isArray(listed.templates) && listed.templates.length >= 1);
  assert.ok(Array.isArray(listed.formats) && listed.formats.length >= 1);
  for (const entry of listed.templates) {
    assert.deepEqual(entry.formats, listed.formats);
    assert.ok(Array.isArray(entry.profile_fields) && entry.profile_fields.length > 0);
    for (const format of listed.formats) {
      const listedProfile = {
        build: "/synthetic/build", model: "/synthetic/model.gguf",
        port: 9300, context: 2048, gpu_layers: 0, format,
      };
      assert.deepEqual(Object.keys(listedProfile).sort(),
        [...entry.profile_fields].sort(), "listed profile fields must be usable");
      const previewedListed = parseSuccess(await tool.execute(
        `templates-preview-${format}`,
        { action: "preview", overrides: entry.overrides, profile: listedProfile }));
      assert.equal(previewedListed.action, "preview");
      assert.equal(previewedListed.preview.format, format);
      assert.equal(previewedListed.preview.declared,
        entry.declared_formats.includes(format));
    }
  }
  console.log("templates:", JSON.stringify({
    action: listed.action, templates: listed.templates.length,
    formats: listed.formats, preview_formats_usable: true,
  }));

  const changesEmptyResult = await tool.execute(
    "changes-empty", { action: "changes" });
  assert.equal(changesEmptyResult.isError, undefined);
  assert.equal(changesEmptyResult.content.length, 1);
  assert.equal(changesEmptyResult.content[0].type, "text");
  const changesEmpty = JSON.parse(changesEmptyResult.content[0].text);
  assert.deepEqual(changesEmptyResult.details, changesEmpty);
  assert.equal(changesEmpty.action, "changes");
  assert.equal(changesEmpty.writes_nothing, true);
  assert.equal(changesEmpty.authorized, false);
  assert.equal(changesEmpty.executed, false);
  assert.deepEqual(changesEmpty.changed_fields, []);
  assert.deepEqual(changesEmpty.format_additions, []);
  assert.deepEqual(changesEmpty.format_removals, []);

  const changesResult = await tool.execute("changes-1", {
    action: "changes",
    overrides: { ...adapter, name: "PRIVATE Changes",
      formats: ["gguf", "sherpa_onnx"] },
  });
  assert.equal(changesResult.isError, undefined);
  assert.equal(changesResult.content.length, 1);
  assert.equal(changesResult.content[0].type, "text");
  const changes = JSON.parse(changesResult.content[0].text);
  assert.deepEqual(changesResult.details, changes);
  assert.equal(changes.action, "changes");
  assert.equal(changes.writes_nothing, true);
  assert.equal(changes.authorized, false);
  assert.equal(changes.executed, false);
  assert.deepEqual(changes.changed_fields,
    ["id", "version", "name", "executable", "args", "formats"]);
  assert.deepEqual(changes.format_additions, ["sherpa_onnx"]);
  assert.deepEqual(changes.format_removals, ["strata_pack"]);
  const changesJson = JSON.stringify(changesResult);
  for (const value of ["PRIVATE", "synthetic-adapter", "bin/synthetic-adapter",
    "Synthetic Adapter"]) {
    assert.ok(!changesJson.includes(value), `changes echoed value: ${value}`);
  }
  console.log("changes:", JSON.stringify({
    action: changes.action, changed_fields: changes.changed_fields,
    format_additions: changes.format_additions,
    format_removals: changes.format_removals, no_values: true,
  }));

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

  const adapterUtf8 = { ...adapter, executable: "bin/合成" };
  const describedUtf8 = parseSuccess(await tool.execute(
    "describe-utf8", { action: "describe", overrides: adapterUtf8 }));
  const pecResult = await tool.execute(
    "pec-1", { action: "pec", overrides: adapterUtf8 });
  assert.equal(pecResult.isError, undefined);
  assert.equal(pecResult.content[0].type, "text");
  const pecText = pecResult.content[0].text;
  const pecBytes = Buffer.byteLength(pecText, "utf8");
  assert.deepEqual(pecResult.details, {
    action: "pec", bytes: pecBytes, writes_nothing: true,
    authorized: false, executed: false,
  });
  assert.ok(pecBytes <= 16 * 1024);
  assert.ok(pecBytes > pecText.length);
  assert.ok(!pecText.includes("PRIVATE") && !pecText.includes("/synthetic"));
  const parsedPec = JSON.parse(pecText);
  assert.deepEqual(Object.keys(parsedPec),
    ["schema", "contract", "engine_id", "executable", "args", "formats"]);
  assert.equal(parsedPec.engine_id, adapterUtf8.id);
  assert.equal(parsedPec.executable, adapterUtf8.executable);
  const authorPec = spawnSync(PYTHON, ["-I", "-B", AUTHOR, "pec"], {
    input: JSON.stringify(describedUtf8.package), encoding: null, timeout: 15000,
  });
  assert.equal(authorPec.status, 0, String(authorPec.stderr));
  assert.ok(Buffer.isBuffer(authorPec.stdout));
  assert.ok(authorPec.stdout.equals(Buffer.from(pecText, "utf8")));
  console.log("pec:", JSON.stringify({
    action: pecResult.details.action, bytes: pecBytes,
    matches_author_pec: true, keys: Object.keys(parsedPec),
  }));

  const exportResult = await tool.execute(
    "export-1", { action: "export", overrides: adapterUtf8 });
  assert.equal(exportResult.isError, undefined);
  assert.equal(exportResult.content.length, 1);
  assert.equal(exportResult.content[0].type, "text");
  const exportText = exportResult.content[0].text;
  const exportBytes = Buffer.byteLength(exportText, "utf8");
  assert.deepEqual(exportResult.details, {
    action: "export", bytes: exportBytes, writes_nothing: true,
    authorized: false, executed: false,
  });
  assert.ok(exportBytes <= 16 * 1024);
  assert.ok(exportBytes > exportText.length);
  assert.ok(!exportText.endsWith("\n"));
  assert.ok(!exportText.includes("PRIVATE") && !exportText.includes("/synthetic"));
  const parsedExport = JSON.parse(exportText);
  assert.deepEqual(Object.keys(parsedExport),
    ["id", "version", "name", "kind", "schemaVersion", "engine"]);
  assert.equal(parsedExport.id, adapter.id);
  assert.equal(parsedExport.engine.executable, adapterUtf8.executable);
  const authorExport = spawnSync(PYTHON, ["-I", "-B", AUTHOR, "export"], {
    input: JSON.stringify({ package: describedUtf8.package,
      local: { build: "PRIVATE" } }), encoding: null, timeout: 15000,
  });
  assert.equal(authorExport.status, 0, String(authorExport.stderr));
  assert.ok(Buffer.isBuffer(authorExport.stdout));
  assert.ok(authorExport.stdout.equals(Buffer.from(exportText, "utf8")));
  console.log("export:", JSON.stringify({
    action: exportResult.details.action, bytes: exportBytes,
    matches_author_export: true, keys: Object.keys(parsedExport),
  }));

  const previewResult = await tool.execute(
    "export-preview-1", { action: "export-preview", overrides: adapterUtf8 });
  const previewListed = parseSuccess(previewResult);
  assert.equal(previewResult.content.length, 1);
  assert.equal(previewResult.content[0].type, "text");
  assert.deepEqual(previewResult.details, previewListed);
  assert.equal(previewListed.action, "export-preview");
  assert.equal(previewListed.writes_nothing, true);
  assert.equal(previewListed.authorized, false);
  assert.equal(previewListed.executed, false);
  assert.equal(previewListed.filename,
    `${adapterUtf8.id}-${adapterUtf8.version}.json`);
  assert.equal(previewListed.bytes, exportBytes);
  assert.equal(previewListed.sha256,
    createHash("sha256").update(Buffer.from(exportText, "utf8")).digest("hex"));
  assert.deepEqual(previewListed.package, JSON.parse(exportText));
  assert.ok(!JSON.stringify(previewResult).includes("PRIVATE"));
  console.log("export-preview:", JSON.stringify({
    action: previewListed.action, filename: previewListed.filename,
    bytes: previewListed.bytes, matches_author_export: true,
    writes_nothing: true,
  }));

  const verifyResult = await tool.execute(
    "verify-1", { action: "verify", package_text: exportText });
  assert.equal(verifyResult.isError, undefined);
  assert.equal(verifyResult.content.length, 1);
  assert.equal(verifyResult.content[0].type, "text");
  const verifyText = verifyResult.content[0].text;
  const verifyBytes = Buffer.byteLength(verifyText, "utf8");
  assert.equal(verifyText, pecText);
  assert.deepEqual(verifyResult.details, {
    action: "verify", bytes: verifyBytes, writes_nothing: true,
    authorized: false, executed: false,
  });
  assert.ok(verifyBytes <= 16 * 1024);
  assert.deepEqual(Object.keys(JSON.parse(verifyText)),
    ["schema", "contract", "engine_id", "executable", "args", "formats"]);
  assert.ok(!verifyText.includes("Synthetic Adapter"));
  assert.ok(!verifyText.includes("PRIVATE") && !verifyText.includes("/synthetic"));
  console.log("verify:", JSON.stringify({
    action: verifyResult.details.action, bytes: verifyBytes,
    matches_same_template_pec: true, keys: Object.keys(JSON.parse(verifyText)),
  }));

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
    ["templates override", {
      action: "templates", overrides: adapter,
    }, "unexpected field"],
    ["templates private", {
      action: "templates", private_profile: sentinelDir, selected_file: sentinel,
    }, "unexpected field"],
    ["templates command", {
      action: "templates", command: "PRIVATE",
    }, "unexpected field"],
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
    ["changes private", {
      action: "changes", overrides: adapter,
      private_profile: sentinelDir, selected_file: sentinel,
    }, "unexpected field"],
    ["changes command", {
      action: "changes", overrides: adapter, command: "PRIVATE",
    }, "unexpected field"],
    ["changes format", {
      action: "changes", overrides: { ...adapter, formats: ["PRIVATE-FORMAT"] },
    }, "local author tool refused the request"],
    ["changes oversized", {
      action: "changes", overrides: { ...adapter, name: "x".repeat(17 * 1024) },
    }, "request exceeds 16 KiB"],
    ["profile format", {
      action: "preview", overrides: adapter,
      profile: { ...profile, format: "PRIVATE-FORMAT-PROFILE" },
    }, "local author tool refused the request"],
    ["override format", {
      action: "preview", overrides: { ...adapter, formats: ["PRIVATE-FORMAT-OVERRIDE"] },
      profile,
    }, "local author tool refused the request"],
    ["pec profile", {
      action: "pec", overrides: adapter, profile,
    }, "unexpected field"],
    ["pec private", {
      action: "pec", overrides: adapter,
      private_profile: sentinelDir, selected_file: sentinel,
    }, "unexpected field"],
    ["pec command", {
      action: "pec", overrides: adapter, command: "PRIVATE",
    }, "unexpected field"],
    ["export profile", {
      action: "export", overrides: adapter, profile,
    }, "unexpected field"],
    ["export private", {
      action: "export", overrides: adapter,
      private_profile: sentinelDir, selected_file: sentinel,
    }, "unexpected field"],
    ["export local", {
      action: "export", overrides: adapter, local: { build: "PRIVATE" },
    }, "unexpected field"],
    ["export command", {
      action: "export", overrides: adapter, command: "PRIVATE",
    }, "unexpected field"],
    ["oversized export", {
      action: "export", overrides: { ...adapter, name: "x".repeat(17 * 1024) },
    }, "request exceeds 16 KiB"],
    ["export-preview profile", {
      action: "export-preview", overrides: adapter, profile,
    }, "unexpected field"],
    ["export-preview private", {
      action: "export-preview", overrides: adapter,
      private_profile: sentinelDir, selected_file: sentinel,
    }, "unexpected field"],
    ["verify profile", {
      action: "verify", package_text: exportText, profile,
    }, "unexpected field"],
    ["verify private", {
      action: "verify", package_text: exportText,
      private_profile: sentinelDir, selected_file: sentinel,
    }, "unexpected field"],
    ["verify command", {
      action: "verify", package_text: exportText, command: "PRIVATE",
    }, "unexpected field"],
    ["verify oversized", {
      action: "verify", package_text: " ".repeat(16 * 1024 + 1),
    }, "request exceeds 16 KiB"],
    ["verify pec text", {
      action: "verify", package_text: pecText,
    }, "local author tool refused the request"],
    ["verify non-text", {
      action: "verify", package_text: {},
    }, "expected package text"],
  ];
  for (const [name, params, expected] of rejected) {
    const result = await tool.execute(name, params);
    assert.equal(result.isError, true, name);
    assert.equal(result.details.error, expected, name);
    assert.ok(!JSON.stringify(result).includes("PRIVATE"), name);
    if (expected === "local author tool refused the request") {
      assert.ok(result.content[0].text.includes("local author tool refused the request"), name);
      assert.ok(result.content[0].text.includes(
        name.startsWith("verify") ? "keep the received package text unchanged"
          : "keep your draft unchanged"), name);
      assert.ok(typeof result.details.recovery === "string" && result.details.recovery.length > 0, name);
    }
  }

  const refused = await tool.execute("refused-1", {
    action: "preview", overrides: adapter, profile: { ...profile, port: true },
  });
  assert.equal(refused.isError, true);
  assert.equal(refused.details.error, "local author tool refused the request");
  assert.ok(!refused.content[0].text.includes("PRIVATE"));
  assert.ok(!refused.content[0].text.includes("Traceback"));
  assert.ok(!refused.content[0].text.includes("true"));
  assert.ok(refused.content[0].text.includes("keep your draft unchanged"));
  assert.ok(refused.content[0].text.includes("retry preview or export"));
  assert.ok(refused.details.recovery.includes("retry preview or export"));

  const recoveryDraft = { ...adapter, name: "Draft Recovery",
    executable: "bin/draft-recovery" };
  const recoverySnapshot = JSON.stringify(recoveryDraft);
  const recoveryGood = await tool.execute(
    "recovery-good-export", { action: "export", overrides: recoveryDraft });
  assert.equal(recoveryGood.isError, undefined);
  const recoveryBadDraft = { ...recoveryDraft, executable: "../PRIVATE/BAD" };
  const recoveryBadExport = await tool.execute(
    "recovery-bad-export", { action: "export", overrides: recoveryBadDraft });
  assert.equal(recoveryBadExport.isError, true);
  assert.equal(recoveryBadExport.details.error, "local author tool refused the request");
  assert.ok(recoveryBadExport.content[0].text.includes("keep your draft unchanged"));
  assert.ok(recoveryBadExport.details.recovery.includes("retry preview or export"));
  assert.ok(!JSON.stringify(recoveryBadExport).includes("PRIVATE"));
  assert.equal(JSON.stringify(recoveryDraft), recoverySnapshot);
  const recoveryBadProfile = await tool.execute(
    "recovery-bad-preview", { action: "preview", overrides: recoveryDraft,
      profile: { ...profile, format: "PRIVATE-FORMAT" } });
  assert.equal(recoveryBadProfile.isError, true);
  assert.equal(recoveryBadProfile.details.error, "local author tool refused the request");
  assert.ok(recoveryBadProfile.content[0].text.includes("keep your draft unchanged"));
  assert.ok(!JSON.stringify(recoveryBadProfile).includes("PRIVATE"));
  const recoveryRetryPreview = parseSuccess(await tool.execute(
    "recovery-retry-preview", { action: "preview", overrides: recoveryDraft, profile }));
  assert.equal(recoveryRetryPreview.action, "preview");
  assert.equal(recoveryRetryPreview.package.id, recoveryDraft.id);
  const recoveryRetryExport = await tool.execute(
    "recovery-retry-export", { action: "export", overrides: recoveryDraft });
  assert.equal(recoveryRetryExport.isError, undefined);
  assert.equal(recoveryRetryExport.content[0].text, recoveryGood.content[0].text);
  console.log("recovery:", JSON.stringify({ draft_preserved: true,
    retry_preview: true, retry_export: true, guidance: true }));

  const aborted = await tool.execute(
    "abort-1", { action: "cancel" }, AbortSignal.abort());
  assert.equal(aborted.isError, true);
  assert.equal(aborted.details.error, "local author tool cancelled");

  assert.deepEqual(readdirSync(root).sort(), before.root);
  assert.deepEqual(readdirSync(sentinelDir).sort(), before.dir);
  assert.equal(readFileSync(sentinel, "utf8"), before.bytes);
  console.log("offline simulation (no Pi runtime, no plugin load): ok");
  console.log("registered tools:", [...registered.keys()].join(","));
  console.log(`templates/changes/describe/preview/pec/export/export-preview/verify/cancel, ${rejected.length} rejected requests and abort/refusal paths passed against real pi_author.py`);
} finally {
  rmSync(root, { recursive: true, force: true });
}
