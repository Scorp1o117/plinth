# ADR 0001: Core layout, content store, index and fingerprint

Status: accepted (phase 1)
Date: 2026-12-06

## Context

Plinth sits between local model files and several inference engines. Two problems drive the
first phase (PRD sections 2.2 and 2.3, 4.1 to 4.3):

* Derived caches (Strata `trunk40*.gguf` and `packs/*`, Basalt `.basalt`) keep working after the
  source weights were swapped, so the engine silently runs the old model.
* Companion files (the 11.5 GB PLE shard, tokenizer, `mmproj`) are byte-identical across quant
  tiers, variants and engines, but are downloaded and stored once per copy.

The Node prototype keys a derived directory by `sha256(JSON.stringify(identity))`, where the
identity contains the source file paths as well as their hashes. Moving a file changes the key and
forces a rebuild, and nothing marks an old directory as stale. The new stamp binds to content only.

## Decision

### Crate layout

```
Cargo.toml                 workspace
crates/plinth-core         library: cas, manifest, fingerprint, hash, error
crates/plinth-cli          binary `plinth`: a thin front end, used for validation
crates/plinth-desktop      reserved for the Tauri shell (not created yet)
```

`plinth-core` has no async runtime and no network code. It is synchronous, `std::fs` based, and
can be called from a Tauri command or a CLI alike. Engine adapters, hardware probing and the
gateway are separate later crates that depend on it, never the other way round.

### Content store (`cas`)

```
<root>/sha256/<first 2 hex>/<64 hex>    blob, named by the SHA-256 of its bytes
<root>/index.json                       blob index
<root>/tmp/                             staging for imports; leftovers are listed by gc
```

* `import(path)`: make a hardlink of the file inside `<root>/tmp`, hash that link as a stream
  (4 MiB reads), then rename it to its blob name. Linking first means a cross-volume source fails
  at once, before a multi-gigabyte read. The original is only read; its attributes, name and
  contents are never changed. The only side effect on it is a higher link count.
* If the link fails and the caller allowed a copy (`CopyPolicy::allow`), the store checks free space
  (`size + reserve`, default reserve 512 MiB) and copies while hashing. The result carries a warning
  and the index records `storage: "copy"`. Without that explicit permission the import fails with
  `LinkFailed` and stores nothing.
* The source file is checked (size and modification time) before and after hashing; a change
  aborts the import.
* `materialize(hash, dest)` hardlinks the blob to `dest` with the same copy policy. It never
  overwrites: an existing `dest` is accepted only if it is already a link to that blob. A copy
  made through the fallback is hashed while written and discarded if it does not match.
* `verify` re-hashes blobs. A hardlinked blob shares its bytes with the original, so rewriting the
  original in place changes the blob; `verify` is how that is detected.
* `gc` lists blobs that no manifest references, blob files missing from the index, and staging
  leftovers. It deletes only when called with `delete = true`. The single delete function refuses
  any path that is not lexically inside the store root. Deleting a blob removes the store's name
  for the file; other links, including the original, are untouched.
* The store is single-writer. There is no cross-process lock in phase 1.

A store lives on one volume, because hardlinks do not cross volumes. A machine with models on two
volumes uses one store per volume.

### Index (`index.json`)

```json
{
  "version": 1,
  "blobs": {
    "<sha256>": { "size": 123, "storage": "hardlink|copy", "added_unix": 0, "manifests": ["<variant id>"] }
  }
}
```

One JSON document, written to `index.json.tmp`, fsynced, then renamed over the old file. A crash
leaves the old or the new index. A damaged or newer-versioned index is an error and is never
overwritten. The blob files are the source of truth for existence; the index adds size and
references. An embedded database (SQLite, redb) was considered and rejected for now: the index holds
one small record per blob (hundreds of entries, not millions), is rewritten rarely, and stays
readable and diffable. The format has a `version` so it can be swapped later.

### Manifest

`Variant` (`plinth.manifest.json`, schema 1): `id`, `family`, `variant` (`official`,
`abliterated`, `custom`), `name`, `engines`, and `files[]` of `{path, role, size, sha256, shared}`.
Roles: `weights`, `ple`, `mmproj`, `mtp`, `loop`, `tokenizer`, `lora`, `other`. Paths are relative
and may not contain `..`, `:` or backslashes. `plan(variant, cas)` reports files present, files to
fetch, `bytes_to_fetch` and `bytes_saved`. A hash that appears twice counts once. A blob whose
stored size contradicts the manifest is an error (`SizeConflict`), not a silent refetch.
`register` records the variant id in the index so gc keeps its blobs.

### Fingerprint and build stamp

```
fingerprint = SHA-256( canonical_json({
    engine_id, engine_version, format_version,
    prep_flags  (sorted),
    sources     (sorted by role): [{role, sha256}]
}) )
```

* Canonical JSON: keys in lexicographic order (the struct field order), no whitespace, UTF-8,
  `serde_json` string escaping. A golden test pins one input and its digest.
* `engine_version` is a release or commit. Converter or tool files that shape the output are sources
  with a `tool:` role, so editing a converter script invalidates the stamp.
* `role` is a label unique within a stamp, for example
  `weights:UD-Q4_K_XL/model-00001-of-00002.gguf`. Paths on disk are not part of the fingerprint.
* `prep_flags` entries are opaque strings; use `--ctx=4096`, not two entries, so sorting keeps
  option and value together.
* `format_version` is Plinth's own number for the artifact format. Bumping it invalidates every
  existing stamp.

`write_stamp(dir, inputs, artifacts)` writes `<dir>/build_stamp.json` (temp file and rename) with the
fingerprint, the normalized inputs and the size of each artifact file.

`check(dir, expected)` returns:

* `Fresh`: stamp present, readable, internally consistent, equal to the expected inputs, and every
  recorded artifact exists with its recorded size.
* `Stale { changes }`: otherwise, with the exact changes (`SourceChanged { role, old, new }`,
  `EngineVersion`, `PrepFlags`, `FormatVersion`, `EngineId`, `SourceAdded`, `SourceRemoved`,
  `ArtifactMissing`, `ArtifactSizeChanged`). A corrupt stamp, an unknown stamp version, or a stamp
  whose fingerprint does not match its own inputs is `Stale`, never `Fresh`.
* `Missing`: no stamp file.

Only `Fresh` is usable (`Status::usable`). Artifact size is a cheap truncation check. It does not
re-hash a 37 GB pack on every start; a full content check remains an explicit, separate operation.

## Consequences

* Swapping shard 1 changes one source hash, so every stamp that depends on it turns `Stale` and
  names that source; nothing depends on file names or mtimes.
* Shared companions are stored once per volume and appear in every engine directory through
  hardlinks, at no extra disk cost.
* Importing by hardlink exposes the store to in-place edits of the originals. `verify` detects it;
  it does not prevent it.
* Cross-volume users pay for copies, and only after an explicit opt-in.
* Windows is the first target. The code uses only `std::fs` hardlinks and `fs4` for free space,
  and builds on other platforms, but only Windows is tested in this phase.
