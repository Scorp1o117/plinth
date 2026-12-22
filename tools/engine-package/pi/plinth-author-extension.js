/**
 * Optional, explicitly loaded Pi tool for the local Plinth author entry.
 *
 * Load explicitly with:
 *   pi -e ./tools/engine-package/pi/plinth-author-extension.js
 *
 * It is not placed in .pi/extensions or ~/.pi/agent/extensions, so it is never
 * auto-discovered. Model input is never used as a command, working directory or
 * local read path: only the fixed pi_author.py entry is run with a fixed
 * argument vector and bounded JSON on stdin. No shell, import, bind, launch,
 * install or upload action is exposed.
 */

import { spawn } from "node:child_process";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const AUTHOR = resolve(HERE, "..", "pi_author.py");
const PYTHON = process.platform === "win32" ? "python" : "python3";
const MAX_REQUEST = 16 * 1024;
const MAX_OUTPUT = 64 * 1024;
const TIMEOUT_MS = 15000;
const ACTIONS = ["describe", "templates", "changes", "preview", "pec", "export", "export-preview", "verify", "cancel"];
const OVERRIDES = ["id", "version", "name", "executable", "args", "formats"];
const PROFILE = ["build", "format", "model", "port", "context", "gpu_layers"];

// Keep only what the Python runtime needs to start and locate its own files;
// never pass the host's full environment (credentials, tokens, proxy, etc.).
const CHILD_ENV = Object.freeze(process.platform === "win32"
  ? {
      PATH: process.env.PATH ?? "",
      PATHEXT: process.env.PATHEXT ?? ".COM;.EXE;.BAT;.CMD",
      SystemRoot: process.env.SystemRoot ?? "",
      WINDIR: process.env.WINDIR ?? process.env.SystemRoot ?? "",
      TEMP: process.env.TEMP ?? "",
      TMP: process.env.TMP ?? "",
    }
  : {
      PATH: process.env.PATH ?? "",
      LC_ALL: "C.UTF-8",
      LANG: "C.UTF-8",
    });

const PARAMETERS = {
  type: "object",
  additionalProperties: false,
  required: ["action"],
  properties: {
    action: {
      type: "string",
      enum: ACTIONS,
      description: "templates lists read-only template overrides, supported preview formats and required profile fields; changes summarizes changed public field names and declared-format additions/removals without values; describe adapts the fixed template; preview maps a local profile; pec returns copyable public PEC text; export returns copyable public package text; export-preview reports the export filename, byte count and SHA-256 without writing; verify checks received public package text and returns PEC text; cancel touches nothing",


    },
    package_text: {
      type: "string",
      description: "Raw received public package JSON text only (six envelope fields, no file path, command or private fields); the entire verify request including JSON envelope and escaping must be at most 16 KiB UTF-8; returns validated PEC description text",
    },
    overrides: {
      type: "object",
      additionalProperties: false,
      description: "Public template overrides; executable stays build-relative and is never opened",
      properties: {
        id: { type: "string" },
        version: { type: "string" },
        name: { type: "string" },
        executable: { type: "string" },
        args: { type: "array", items: { type: "string" } },
        formats: {
          type: "array",
          description: "Template format declarations; use supported formats listed by action templates",
          items: { type: "string" },
        },
      },
    },
    profile: {
      type: "object",
      additionalProperties: false,
      description: "Author preview labels; build and model are display-only strings and are never opened or read",
      properties: {
        build: { type: "string" },
        model: { type: "string" },
        port: { type: "integer", minimum: 1, maximum: 65535 },
        format: { type: "string", description: "Supported format listed by action templates" },
        context: { type: "integer", minimum: 1 },
        gpu_layers: { type: "integer", minimum: 0 },
      },
    },
  },
};

class RequestError extends Error {}

function isRecord(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function pick(source, allowed) {
  const result = {};
  if (source === undefined) return result;
  if (!isRecord(source)) throw new RequestError("expected an object");
  for (const key of Object.keys(source)) {
    if (!allowed.includes(key)) throw new RequestError("unexpected field");
  }
  for (const key of allowed) {
    if (Object.prototype.hasOwnProperty.call(source, key)) result[key] = source[key];
  }
  return result;
}

function requestFor(params) {
  if (!isRecord(params)) throw new RequestError("expected an object");
  if (!ACTIONS.includes(params.action)) throw new RequestError("unknown action");
  const allowed = (params.action === "cancel" || params.action === "templates")
    ? ["action"]
    : params.action === "verify" ? ["action", "package_text"]
      : params.action === "describe" || params.action === "changes"
        || params.action === "pec" || params.action === "export"
        || params.action === "export-preview"
        ? ["action", "overrides"]
        : ["action", "overrides", "profile"];
  for (const key of Object.keys(params)) {
    if (!allowed.includes(key)) throw new RequestError("unexpected field");
  }
  if (params.action === "cancel") return { action: "cancel", body: null };
  if (params.action === "templates") return { action: "templates", body: "{}" };
  if (params.action === "verify") {
    if (typeof params.package_text !== "string") {
      throw new RequestError("expected package text");
    }
    const body = JSON.stringify({ package_text: params.package_text });
    if (Buffer.byteLength(body, "utf8") > MAX_REQUEST) {
      throw new RequestError("request exceeds 16 KiB");
    }
    return { action: "verify", body };
  }
  const overrides = pick(params.overrides, OVERRIDES);
  if (params.action === "describe" || params.action === "changes"
      || params.action === "pec" || params.action === "export"
      || params.action === "export-preview") {
    const body = JSON.stringify({ overrides });
    if (Buffer.byteLength(body, "utf8") > MAX_REQUEST) {
      throw new RequestError("request exceeds 16 KiB");
    }
    return { action: params.action, body };
  }
  if (!Object.prototype.hasOwnProperty.call(params, "profile")) {
    throw new RequestError("missing profile");
  }
  const profile = pick(params.profile, PROFILE);
  const body = JSON.stringify({ overrides, profile });
  if (Buffer.byteLength(body, "utf8") > MAX_REQUEST) {
    throw new RequestError("request exceeds 16 KiB");
  }
  return { action: "preview", body };
}

function success(output) {
  return {
    content: [{ type: "text", text: JSON.stringify(output) }],
    details: output,
  };
}

const REFUSAL = "local author tool refused the request";

function failure(text) {
  return {
    isError: true,
    content: [{ type: "text", text }],
    details: { error: text },
  };
}

function refusal(action) {
  const recovery = action === "verify"
    ? "keep the received package text unchanged; check it is the full six-field public package (not a PEC, path or private field), then retry verify; for saved package text over the request limit use author.py pec."
    : "keep your draft unchanged, fix the public overrides or profile fields/formats (templates lists allowed fields and formats), then retry preview or export.";
  return {
    isError: true,
    content: [{ type: "text", text: `${REFUSAL}; ${recovery}` }],
    details: { error: REFUSAL, recovery },
  };
}

function runAuthor(action, body, signal) {
  if (signal?.aborted) return Promise.resolve(failure("local author tool cancelled"));
  return new Promise((resolvePromise) => {
    const stdio = action === "cancel"
      ? ["ignore", "pipe", "pipe"]
      : ["pipe", "pipe", "pipe"];
    let child;
    try {
      child = spawn(PYTHON, ["-IBS", AUTHOR, action], {
        cwd: HERE,
        env: CHILD_ENV,
        shell: false,
        stdio,
        windowsHide: true,
      });
    } catch {
      resolvePromise(failure("local author tool unavailable"));
      return;
    }
    let settled = false;
    let timer;
    let outputBytes = 0;
    const stdoutChunks = [];
    const finish = (value, terminate = false) => {
      if (settled) return;
      settled = true;
      if (timer !== undefined) clearTimeout(timer);
      if (signal) signal.removeEventListener("abort", abort);
      if (terminate) {
        try { child.stdin?.destroy(); } catch { /* ignore cleanup error */ }
        try { child.stdout?.destroy(); } catch { /* ignore cleanup error */ }
        try { child.stderr?.destroy(); } catch { /* ignore cleanup error */ }
        if (child.exitCode === null && child.signalCode === null) {
          try { child.kill("SIGKILL"); } catch {
            try { child.kill(); } catch { /* ignore cleanup error */ }
          }
        }
      }
      resolvePromise(value);
    };
    const abort = () => finish(failure("local author tool cancelled"), true);
    const bounded = (chunk) => {
      if (settled) return;
      outputBytes += chunk.length;
      if (outputBytes > MAX_OUTPUT) {
        finish(failure("local author tool output exceeded limit"), true);
      }
    };
    child.stdout?.on("data", (chunk) => {
      if (settled) return;
      bounded(chunk);
      if (!settled) stdoutChunks.push(chunk);
    });
    child.stderr?.on("data", bounded);
    child.on("error", () => finish(failure("local author tool unavailable")));
    child.on("close", (code) => {
      if (settled) return;
      if (code !== 0) return finish(refusal(action));
      try {
        const output = JSON.parse(Buffer.concat(stdoutChunks).toString("utf8"));
        if (!isRecord(output) || output.action !== action) throw new Error("bad output");
        if (action === "pec" || action === "verify" || action === "export") {
          if (typeof output.text !== "string") throw new Error("bad output");
          const bytes = Buffer.byteLength(output.text, "utf8");
          if (bytes > MAX_REQUEST) throw new Error("bad output");
          const parsed = JSON.parse(output.text);
          const fields = action === "export"
            ? ["id", "version", "name", "kind", "schemaVersion", "engine"]
            : ["schema", "contract", "engine_id", "executable", "args", "formats"];
          if (!isRecord(parsed) || Object.keys(parsed).length !== fields.length
              || fields.some((key) => !Object.prototype.hasOwnProperty.call(parsed, key))) {
            throw new Error("bad output");
          }
          if (action === "export" && (parsed.kind !== "engine"
              || parsed.schemaVersion !== 1 || !isRecord(parsed.engine))) {
            throw new Error("bad output");
          }
          return finish({
            content: [{ type: "text", text: output.text }],
            details: {
              action, bytes, writes_nothing: true,
              authorized: false, executed: false,
            },
          });
        }
        return finish(success(output));
      } catch {
        return finish(failure("invalid local author tool output"));
      }
    });
    if (signal?.aborted) {
      abort();
      return;
    }
    if (signal) signal.addEventListener("abort", abort, { once: true });
    timer = setTimeout(() => {
      finish(failure("local author tool timed out"), true);
    }, TIMEOUT_MS);
    if (body !== null) {
      child.stdin?.on("error", () => {});
      child.stdin?.end(body, "utf8");
    }
  });
}

export default function plinthAuthorExtension(pi) {
  pi.registerTool({
    name: "plinth_author",
    label: "Plinth Author",
    description: "List available authoring templates and supported preview formats, summarize public field and format changes, generate an adapted Plinth engine description from the fixed Firefly template (structured describe, copyable public PEC text with pec, or copyable public package text with export), preview the export filename, byte count and SHA-256 with export-preview, verify received public package text into PEC text, preview it locally, or cancel. Only local authoring work: never imports, binds, launches, submits, installs or authorizes anything, and never reads model-selected local paths or writes files.",
    promptSnippet: "List authoring templates or formats, summarize changes, generate, preview, verify, copy or cancel a local Plinth engine author package",
    promptGuidelines: [
      "Use plinth_author only for local template listing, description generation, preview, received-package verification, copyable PEC/package text or cancel; never use it to import, bind, launch, submit, install or authorize an engine.",
      "plinth_author action templates lists each template's ready-to-use overrides, supported format names accepted by preview, declared formats and required profile fields without reading local files or writing; use those listed formats in preview.",
      "plinth_author action changes summarizes only changed allowed public field names and declared-format additions/removals from the template to the adapted package; it never returns values, private settings, paths or commands, writes nothing, and does not change describe/export output.",
      "plinth_author action pec returns only public PEC description text suitable for pasting into the Plinth Engines custom preview; it has no wrapper or local paths and is at most 16 KiB UTF-8.",
      "plinth_author action export returns only the public package envelope text byte-identical to author.py export with empty local; the user must manually save, review and submit it if desired; the tool never uploads, writes files or submits.",
      "plinth_author action export-preview returns only the recommended public package filename (id-version.json), exact UTF-8 byte count, SHA-256 of the bytes export would return, and the validated public package; it writes no file and does not replace export, describe or verify.",
      "plinth_author action verify accepts only package_text: raw six-field public package JSON text (not a file path, command, private field or PEC description); the whole verify request including JSON envelope and escaping must be at most 16 KiB UTF-8, and it returns validated PEC description text without echoing rejected input; it never reads files, writes, installs, authorizes or executes.",
      "plinth_author preview profile.build and profile.model are display labels only and are never opened; private_profile and selected_file are not accepted.",
    ],
    parameters: PARAMETERS,
    async execute(_toolCallId, params, signal, _onUpdate, _ctx) {
      try {
        const request = requestFor(params);
        return await runAuthor(request.action, request.body, signal);
      } catch (error) {
        return failure(error instanceof RequestError ? error.message : "invalid request");
      }
    },
  });
}
