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
    "devices": [0, 1],
    "mmap_experts": false,
    "vision_gpu": true,
    "vision_max_tokens": 512
  },
  "extra_args": ["--temp", "0.7"]
}
```

* `schemaVersion` is `1` in 0.1.9. A file with a newer version is refused whole with the reason
  (`params_file_invalid`); Plinth refuses to start with it.
* The fields are the launch-profile fields (`LaunchProfile` in `crates/plinth-engines/src/modelmeta.rs`):
  engine, preset, context, layers, experts in RAM, alias, embeddings, draft model, PLE table, MTP, `tuning`
  (cache type, Flash Attention, batch, threads, parallel, the Strata/PolyStrata reserves, drafting, cards, and the
  Strata GGUF route's reader options) and `extra_args` (one argument per element, never through a shell).
* The Strata GGUF route's reader options are `tuning.mmap_experts`, `tuning.vision_gpu` and `tuning.vision_max_tokens`: the
  experts mapped from the model files (Plinth's default; `false` is the flag absent, and the engine then loads every expert
  into RAM), the external picture reader on the card (`"vision".gpu`; unset and `false` are the CPU reader Plinth has always
  written), and the most image tokens one picture may become (`"vision".max_tokens`; unset is 300, `0` is the engine's own
  no limit). The image limit is per picture: it is not the conversation length and never a video memory figure, and the plan,
  the prepare and the launch all read the same values (the section is written only when the projector and the reader are
  there). A build that has no such option says so in the plan instead of writing the field, and the native `.strata` pack
  route and PolyStrata are unchanged (their catalogs mark those controls `engine_has_no_option`). A person's own
  `--mmap-experts` in the extra arguments is written once (Plinth leaves its copy out) and runs last; when the switch says off
  and the extra arguments name the flag, the plan says which one runs (the person's, with their own flag) instead of silently
  splitting the answer.
* Unknown fields are refused (`deny_unknown_fields`), not dropped: a file written by a newer Plinth is reported
  instead of reinterpreted.
* `model` must equal the model the file is read for. A file copied under another model's name is refused.
* Validation is the same as a saved profile: context 256..4,194,304, plausible layer counts, alias 1..128
  characters without control characters, tuning ranges, draft model and PLE ids inside `models/` and ending
  in `.gguf`, extra-argument shape.
* Omitted fields are Plinth's defaults, worked out for the PC and the engine at launch. An empty editor control
  is omitted, never written as `0`.

## Conflict rule

Disk is the source of truth. `GET /models/params` answers the file with a fingerprint (`identity`, `mtime_ms`, `size`,
`sha256`). `POST /models/params` sends the fingerprint back; when the file changed outside Plinth, nothing is
written and the answer is `409 params_file_conflict` with the current disk file. The screen then offers
"use the disk version", "keep my version" (send the fingerprint of the displayed disk version), or cancel.
A second edit stops the save again. Reset follows the same rule. The legacy `force` flag cannot skip this check.

For malformed JSON or invalid settings, the editor receives `422 params_file_invalid` with the path, reason and
fingerprint of the original bytes. Reload after repairing the file externally, or explicitly confirm backup and
reset or replacement. Both POST routes require `recover: true` and the matching `expected` fingerprint for
recovery. Plinth saves a unique sibling `launch-*.json.bak`, checks the original again, then removes it or
atomically replaces it. The response names the backup in `backup`. A failed backup, a different declared model
or a read failure leaves the original untouched. See [the recovery checks](evidence/params-019/recovery.txt).

Before download, Prepare opens the selection's preset controls until the model has a library id.
The launch file takes precedence over an automatic default profile, including for imports stored on another volume.

## Which launch it drives

`resolve_launch` reads the file when no named profile was chosen. A named profile is an explicit choice and wins.
The resolved launch reports `profile: "params-file"`, so a start from the file is never shown as profile-less and
its engine is not re-chosen by the autoload recommendation. The desktop's start path does the same: a model with no
profile chosen and a launch file on disk starts from it; a file whose engine differs from the engine being started
is refused with the file's engine and the requested engine in the sentence.

The editor's command preview is built from the same values as the file (`js/screens/params.js`), and the backend
maps the same fields into `LaunchOptions`, so the preview matches what the next start builds.

## Catalog: real vs fallback

`GET /params/catalog?engine=<id>&native=<true|false>&model=<library id>` returns `{schemaVersion, engine, native, params:[...]}`;
without `engine` it returns every engine. Each entry has `key` (a real launch-file field), `kind` (bool, number,
enum, text, cards, raw), `group`, `advanced`, i18n `label`/`description` keys, `unit`, `default`,
`options`, `requires_restart`, `engines`, `formats`, `supported`, `why_not`, and `notes` (what has to be said beside the
control, each reason as an i18n key and as the English sentence; empty for a control with nothing to say). `model` adds
what can be read about that model's launch (the build that would start it and the model's own metadata); it runs no
program of the engine and touches no card, and a model that cannot be read gets the engine's own list.

| Engine | What 0.1.9 offers | Source of truth |
|---|---|---|
| llama.cpp | The full catalog: context, preset, alias, layers, experts in RAM, cards, cache type (f16/q8_0/q4_0), Flash Attention, batch, threads, requests at once, drafting, projector in RAM, extra args | `crates/plinth-engines/src/llama_cpp` and the launch-file fields it reads |
| Strata (GGUF route) | context, preset, alias, cards, cache type, video-memory reserve, model kept in RAM, pool workers, prefill, conversation cache, extra args | `Tuning::supported(Strata, false)` and the GGUF route's own flags |
| Strata (`.strata` native) | context, preset, alias, cards, cache type, video-memory reserve, extra args | `Tuning::supported(Strata, true)`; the native route ignores the rest |
| PolyStrata | context, preset, alias, cards, cache type plus its own `nvfp4`, threads, video-memory reserve, conversation cache, drafting, extra args | `Tuning::supported(Polystrata, false)` and the adapter |
| Basalt | context, preset, alias, cards, cache type (`nvfp4` beside the default `fp16`, issue #279), extra args | `Tuning::supported(Basalt, false)` and `crates/plinth-engines/src/kvsupport.rs`: the precision is the `kv` key of the model entry of the config Plinth generates, and the word is judged from the build, the pack and the launch |

A field an engine has no option for is returned with `supported: false` and
`why_not: "engine_has_no_option"` (or `"format_only"`), and the screen draws it disabled with that reason. No
flag is invented for an engine without a capability schema; `extra_args` remains the fallback, and a raw flag
that duplicates a structured control blocks saving. Engine-owned flags must be removed. The catalog lists
them in `owned_flags`, and the save route also checks the engine rules.

## UI entry points

One editor, one address: `#/models/params/<model id>` (the id URL-encoded). `#/prepare/config`, `#/tuning` and
`#/workspace/tuning` open the same editor for the current model, keeping their old links. The model library row,
Studio's current-model card, a running instance on the Instances page and Prepare's custom configuration all link
here.

### What the first screen holds

The page is `Launch options` first: the catalog's Basics group (context length and the launch preset) is drawn open
and at the top, so the two choices most people come for are visible without expanding anything. Memory and Speed
follow, and the advanced controls stay behind `More options`.

The launch file itself is one labelled fold below the two columns — *"Advanced: the file on disk and the command"*
— holding the JSON path, show-in-folder, reload, reset-to-defaults and the command preview. It is never a card above
the controls, and it is never hidden without a cue: the summary carries the file's own badge, the line under it says
what is inside, and while it is collapsed the page head carries an `Advanced: file and command` shortcut that opens
it and scrolls it into view. Its open state survives a control change (the panel is re-rendered on every edit).

### One page, one model id, and never a substitution

Opening a model's parameters is a read. The page is scoped to the id in its own address (`#/models/params/<id>`,
or the id the current selection names for `#/prepare/config`), and it does **not** change what the app is looking
at: no `current_model` write, no run abandoned, no engine touched. The `#/prepare/config` entry resolves the id
through every row of that repo and takes the first row that really holds the selected file — the first entry of a
row is not that model's file — and only a row whose revision is unknown or equal, never a known-different revision.
The repo, the revision and the file are the identity all the way through: the page's own head, the launch file it
reads and writes (`params/<id>.launch.json`), the command preview, the saved JSON and the `instance_start` it
builds (which carries `revision`) all name the same model. A model the library has no row for shows an explicit
"not in the library listing" state naming its id (with a reload action), never another selection's file.

### A running model

While the engine is holding any model, this page offers no one-click start at all. For this model (running,
starting or stopping) the only save is labelled **save for the next start** and nothing is applied to the running
engine. For another model the page says which model and port the engine is holding (its top notice, the "when
changes apply" card and the bar all name it), keeps a link to the Instances page, and the start action refuses
with that model's name and port if it is reached anyway — starting here would stop it first, and that is never
silent. Save-for-next-start's own facts are unchanged: The bar says
whether anything is unsaved and names the port the model serves on; the `When changes apply` card switches to
`Restart needed` and explains that the running engine keeps what it started with until it is restarted. The restart
therefore stays the person's own move on the Instances page, where the bar links — this page never restarts or
starts a running model, and the start action itself refuses (with the port in the sentence) if it is reached anyway.

### A conflict

A blocked save outranks every other state: the state badge is `Conflict` (rose) or `Extra arguments` (sand), never
the green `Saved`, and the file card's own badge says `Conflict` too. The bar states the reason and keeps a
**resolve** action next to the blocked save; the page head carries the same action, and either one scrolls the
notice back into view and focuses it (`#params-conflict`, `tabindex="-1"`). Nothing on the page reads as usable
while a save is refused: no control is committed, and the save buttons stay `aria-disabled` with the reason beside
them.

### The bottom bar

The save bar sticks to the bottom of the scroll area. Its actions are the last tab stops on the page (revert,
resolve, save, and `Save and start` only when nothing is running), Tab reaches every one of them, and the last field
of the page can always be scrolled clear of the bar — asserted by `tools/shoot-params-019.mjs` at 1600x900 and
860x900 with the file fold both closed and open.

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
  chosen, the first screen holds the presets and the context length with the file/reset/command behind one labelled
  fold, a running model (clean, dirty and starting) never offers a second start and words the save for the next start,
  a conflict keeps its jump action and no green badge, the catalog decides the controls (including one drawn
  disabled with its reason) in both languages, and the two cross-model checks: opening another model's page asks
  for no start/switch/stop and rewrites no selection (A), and a pinned revision's Q8 keeps its repo/revision/file
  through the title, the command, the saved file and `instance_start` on a cold start, after a Q4 is on offer, and
  with a row missing (B).
* `crates/plinth-desktop/tools/shoot-params-019.mjs` — the evidence run in
  `docs/evidence/params-019/`, and the checks a unit test cannot make: presets and context length visible without
  expanding, the JSON path not on the first screen, a head shortcut that opens the fold, Tab reaching every bar
  action with the bar's last action as the last tab stop, the bar not covering the last field at 1600x900 and
  860x900 with the fold closed and open, the running state's bar/port/`Restart needed`, and the conflict's jump
  action. It writes `params-<state>-<lang>-<w>x<h>.png` for normal, advanced (fold open), running-clean,
  running-dirty and conflict, in en and zh-CN at both sizes, and fails the run on any failed check or row audit.
