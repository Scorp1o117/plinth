# Per-model launch files (Plinth 0.1.9, issue #219)

Plinth 0.1.9 adds one editable launch file per model and one parameter editor that reads it. This note is the
contract: where the file is, what it holds, which engines have a real catalog, and what is deliberately not
covered.

## Path

```
<data dir>/params/<model id>.launch.json
```

The model id is the library id `owner/repo/revision/file.gguf`, so the file is:

| OS | Example |
|---|---|
| Windows | `%APPDATA%\Plinth\params\Qwen\Qwen3-0.6B-GGUF\main\Qwen3-0.6B-Q8_0.gguf.launch.json` |
| Linux | `$XDG_CONFIG_HOME/Plinth/params/Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf.launch.json` |
| anywhere | `$PLINTH_DATA_DIR/params/...` when the variable is set (tests, scripts, portable runs) |

Every `/` of the library id is a folder, the last segment keeps the model file's name and gains `.launch.json`.
A segment that is empty, `.`, `..`, or holds `\` or `:` is refused, so a file can never leave `params/`. The
model library itself (possibly read-only, possibly on another volume) is never written to.

The data dir is the one in `docs/adr/0002-release-architecture.md` and `plinth settings` uses: `PLINTH_DATA_DIR`,
else `%APPDATA%\Plinth` on Windows, else `$XDG_CONFIG_HOME/Plinth` / `~/.config/Plinth`.

## Format

```json
{
  "schemaVersion": 1,
  "model": "Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf",
  "engine": "llama_cpp",
  "preset": "balanced",
  "context": 32768,
  "gpu_layers": 28,
  "n_cpu_moe": null,
  "alias": "qwen",
  "embedding": false,
  "draft_model": null,
  "ple_gguf": null,
  "mtp": false,
  "tuning": {
    "cache_type": "q8_0",
    "flash_attn": true,
    "batch": 256,
    "threads": 8,
    "devices": [0, 1]
  },
  "extra_args": ["--temp", "0.7"]
}
```

* `schemaVersion` is `1` in 0.1.9. A file with a newer version is refused whole with the reason
  (`params_file_invalid`); Plinth never partly applies or rewrites it.
* The fields are the launch-profile fields (`LaunchProfile` in `crates/plinth-engines/src/modelmeta.rs`):
  engine, preset, context, layers, experts in RAM, alias, embeddings, draft model, PLE table, MTP, `tuning`
  (cache type, Flash Attention, batch, threads, parallel, the Strata/PolyStrata reserves, drafting, cards) and
  `extra_args` (one argument per element, never through a shell).
* Unknown fields are refused (`deny_unknown_fields`), not dropped: a file written by a newer Plinth is reported
  instead of reinterpreted.
* `model` must equal the model the file is read for. A file copied under another model's name is refused.
* Validation is the same as a saved profile: context 256..4,194,304, plausible layer counts, alias 1..128
  characters without control characters, tuning ranges, draft model and PLE ids inside `models/` and ending
  in `.gguf`, extra-argument shape.
* Omitted fields are Plinth's defaults, worked out for the PC and the engine at launch. An empty editor control
  is omitted, never written as `0`.

## Conflict rule

Disk is the source of truth. `GET /models/params` answers the file with a fingerprint (`mtime_ms`, `size`,
`sha256`). `POST /models/params` sends the fingerprint back; when the file changed outside Plinth, nothing is
written and the answer is `409 params_file_conflict` with the current disk file. The screen then offers
"use the disk version", "keep my version" (a save with `force`), or cancel. `reset` follows the same rule.
`reload` reads the disk again.

## Which launch it drives

`resolve_launch` reads the file when no named profile was chosen. A named profile is an explicit choice and wins.
The resolved launch reports `profile: "params-file"`, so a start from the file is never shown as profile-less and
its engine is not re-chosen by the autoload recommendation. The desktop's start path does the same: a model with no
profile chosen and a launch file on disk starts from it; a file whose engine differs from the engine being started
is refused with the file's engine and the requested engine in the sentence.

The editor's command preview is built from the same values as the file (`js/screens/params.js`), and the backend
maps the same fields into `LaunchOptions`, so the preview matches what the next start builds.

## Catalog: real vs fallback

`GET /params/catalog?engine=<id>&native=<true|false>` returns `{schemaVersion, engine, native, params:[...]}`;
without `engine` it returns every engine. Each entry has `key` (a real launch-file field), `kind` (bool, number,
enum, text, cards, raw), `group`, `advanced`, i18n `label`/`description` keys, `unit`, `default`,
`options`, `requires_restart`, `engines`, `formats`, `supported`, `why_not`.

| Engine | What 0.1.9 offers | Source of truth |
|---|---|---|
| llama.cpp | The full catalog: context, preset, alias, layers, experts in RAM, cards, cache type (f16/q8_0/q4_0), Flash Attention, batch, threads, requests at once, drafting, projector in RAM, extra args | `crates/plinth-engines/src/llama_cpp` and the launch-file fields it reads |
| Strata (GGUF route) | context, preset, alias, cards, cache type, video-memory reserve, model kept in RAM, pool workers, prefill, conversation cache, extra args | `Tuning::supported(Strata, false)` and the GGUF route's own flags |
| Strata (`.strata` native) | context, preset, alias, cards, cache type, video-memory reserve, extra args | `Tuning::supported(Strata, true)`; the native route ignores the rest |
| PolyStrata | context, preset, alias, cards, cache type plus its own `nvfp4`, threads, video-memory reserve, conversation cache, drafting, extra args | `Tuning::supported(Polystrata, false)` and the adapter |
| Basalt | context, preset, alias, cards, extra args | `Tuning::supported(Basalt, false)`: it picks everything else itself |

A field an engine has no option for is returned with `supported: false` and
`why_not: "engine_has_no_option"` (or `"format_only"`), and the screen draws it disabled with that reason. No
flag is invented for an engine without a capability schema; `extra_args` remains the fallback, and a raw flag
that duplicates a structured control is shown as a conflict that blocks saving until the person chooses.

## UI entry points

One editor, one address: `#/models/params/<model id>` (the id URL-encoded). `#/prepare/config`, `#/tuning` and
`#/workspace/tuning` open the same editor for the current model, keeping their old links. The model library row,
Studio's current-model card, a running instance on the Instances page and Prepare's custom configuration all link
here.

Progressive disclosure: Basics, Memory, Speed and precision, then one folded "More options" level. A search field
filters the controls by name. A running model says the change takes effect after a restart; no hot-apply is claimed.

## Deliberate exclusions in 0.1.9

* The download manager/page is a separate workstream and is not touched here.
* The vision projector (`mmproj`) stays a model setting (`plinth.model.json`), not a launch-file field: it names
  another model file, and the launch file is about launch options.
* Engine installation, engine updates and Basalt packing stay in Prepare/Engines.
* No hot reload, no file watcher: opening, reloading and resetting read the disk; a change made while the page is
  open is caught by the fingerprint on save.
* No auto-migration of `settings.json` presets into launch files. They remain the fallback editor values until the
  first save writes a file.

## Tests

* `crates/plinth-engines/src/launchfile.rs` — path mapping, round trip, schema/unknown-field refusal, external-edit
  conflict, delete conflict, reset, default root.
* `crates/plinth-engines/src/modelmeta.rs` — a saved file drives `resolve_launch`, a named profile wins, an invalid
  file refuses the start.
* `crates/plinth-engines/src/params.rs` — every catalog key is a real launch-file field, the adapter-supported
  tuning list matches, unsupported fields are marked not invented.
* `crates/plinth-desktop/tools/test-routes.mjs` and `check-routes.mjs` — the deep link, the Prepare alias and the
  editor panel; `check-i18n.mjs` — both languages; `layout-audit.mjs` — 1600/860 layout.
* `crates/plinth-desktop/tools/test-params-019.mjs` — the screen itself, in Node with the management routes stubbed:
  the deep link reads that model's file, a save sends the fingerprint it read and omits what nobody set, an external
  edit writes nothing and offers the three choices, a raw flag duplicating a control blocks saving until one side is
  chosen, a running model says the change applies at the next start, and the catalog decides the controls (including
  one drawn disabled with its reason) in both languages.
* `crates/plinth-desktop/tools/shoot-params-019.mjs` — `docs/evidence/params-019/`: the editor, the file card,
  an external-edit conflict, a raw-flag conflict and a running model, at 1600x900 and 860x900, with the row audit and
  the one-line label fit run on the same page and viewport as each shot.
