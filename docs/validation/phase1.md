# Phase 1 validation: content store, manifest plan, build stamps

Session model: claude-sonnet-5.5 (Kiro IDE, dispatched worker).
Date: 2026-12-06. Machine: Windows, NVMe D:, C: system volume.

Scope kept to the owner's rule: no downloads, no engine runs, no conversions, no full regression
of the old app. Originals were only read and hardlinked.

Raw log of the run: [`phase1-run.txt`](phase1-run.txt). Generated manifests, inputs and the stamp:
[`artifacts/`](artifacts/). Reproduce with `scripts/validate-phase1.ps1`.

## Toolchain

| Item | Value |
| --- | --- |
| Rust | stable 1.100.1, `x86_64-pc-windows-msvc`, profile `minimal` |
| Location | `<toolchains>\rust` (`RUSTUP_HOME` and `CARGO_HOME` under it). Nothing written to `%USERPROFILE%\.cargo` or `.rustup` |
| Size | rustup 597 MB + cargo (registry cache, downloaded crates) 229 MB = 838 MB |
| Linker | project-local MSVC 14.44.35207 and Windows SDK 10.0.28000.0 from `local-inference-manager\data\basalt-build`, wired in `scripts/msvc-env.ps1`. No Visual Studio, Build Tools or admin rights |
| One adjustment | That MSVC package ships only the static CRT (`libcmt.lib`), no `msvcrt.lib`. `.cargo/config.toml` sets `-C target-feature=+crt-static`. A hello-world and the workspace link and run. Side benefit: no VC++ redistributable needed |

## Build and unit/integration tests

`cargo test --workspace`: 58 tests, 0 failed, no compiler warnings.

| Suite | Tests | Covers |
| --- | --- | --- |
| unit (hash, manifest, cas) | 6 | SHA-256 vectors, hash validation, manifest rejects, delete guard refuses paths outside the root |
| `tests/cas.rs` | 20 | layout, 9 MiB multi-buffer streaming, hardlink identity, re-import, empty file, directory input, expected-hash mismatch stores nothing, hardlink failure without permission, hardlink failure to copy with warning (cross-volume error 17 and a non-volume failure), refusal when free space is short, materialize link / idempotence / never-overwrite / copy fallback / corrupt blob not propagated, corrupt blob detection (flipped byte, truncation, missing file, in-place edit of the original), damaged index not overwritten, gc dry run vs delete, untracked and tmp leftovers, references protect blobs, traversal-proof `blob_path` |
| `tests/fingerprint.rs` | 22 | golden canonical JSON and digest, order independence, every input kind changes the fingerprint, stale detection per input kind (format_version, engine_id, engine_version, prep_flags, source changed/added/removed, converter, artifact missing/resized), Missing, Fresh, damaged/tampered/unsupported stamps never usable |
| `tests/manifest_plan.rs` | 10 | empty/full store, only-shard-1 variant, duplicate hash counted once, blob deleted behind the store's back, size conflict, invalid manifest, register + gc, shared companions across two variants, JSON round trip |

## Validation on real files

### 1. Import and SHA-256 check against the prototype's pinned values

Every file was imported with `--expect-sha256 <value from local-inference-manager/src/manifest.json>`;
an import with a different hash fails and stores nothing. All matched.

| File | Bytes | SHA-256 (pinned = computed) | Placement | Time |
| --- | ---: | --- | --- | ---: |
| UD-Q4_K_XL shard 1 (`%USERPROFILE%\Downloads`) | 24,719,106,144 | `aeb7f031efa5863a...426cf511` | hardlink, C: store | 11.7 s |
| UD-Q4_K_XL shard 2 (`%USERPROFILE%\Downloads`) | 11,520,258,240 | `419b93856e79a6f2...808dc4b4` | hardlink, C: store | 5.1 s |
| Strata `Compact-abliterated.strata` | 11,489,329,152 | `38360e9a979b538e...22cb4e3b` | hardlink, D: store | 5.2 s |
| Strata `PLE-Q4.gguf` | 11,520,226,288 | `2d98fe1c307fa804...1cda2c60` | hardlink, D: store | 5.1 s |
| tokenizer `chat_template.jinja` | 11,897 | `33d8fe1cbc49b332...6eb958e0` | hardlink, D: store | 0.0 s |
| tokenizer `generation_config.json` | 201 | `fd7aeda4b1c5c23c...c83a09fc` | hardlink, D: store | 0.0 s |
| tokenizer `tokenizer.json` | 13,305,274 | `acfb8b5f1aefe5b6...6983262e` | hardlink, D: store | 0.0 s |
| tokenizer `tokenizer_config.json` | 8,645 | `316eca8075beddb0...c8dafda9` | hardlink, D: store | 0.0 s |
| shard 2 as stored in the IQ2_XS mirror (`data\onboarding-clean\iq2-full-mirror\downloads\419b9385...`) | 11,520,258,240 | `419b93856e79a6f2...808dc4b4` | hardlink, D: store | 5.2 s |

Hashing ran at about 2.1 GB/s. The files not present locally (`mmproj`, `MTP.strata`, `Loop.safetensors`,
`tiktoken.model`, Balanced/Ultra/Vision `.strata`) were not imported and nothing was fetched.

**Two stores, not one.** The GGUF shards are on C: and the Strata assets are on D:, and a hardlink
cannot cross volumes. A single store at `<workspace>\cas-validate` could only have held the
shards by copying 36 GB, which the owner rule forbids. The shards therefore went into a second store
on C: (`%USERPROFILE%\AppData\Local\Plinth\cas-validate-c`); everything on D: went into the requested
`<workspace>\cas-validate`. This is also the intended design: one store per volume.

**Cross-volume refusal, checked live.** Importing the C: shard 2 into the D: store failed in 0.02 s
with `different volume ... (os error 17); copying is disabled (a copy would use 11520258240 extra bytes)`.
It did not read the file, and stored nothing. The staging link is made before hashing, so this is
free.

**Fallback copy, checked live on a 525-byte file** (`--allow-copy`): `COPIED ... warning: hardlink
failed (different volume ...); copied 525 bytes into the store, this uses extra disk space`.
`gc` then listed it as unreferenced, did not delete it in the dry run, and deleted it (and only it)
with `--delete`. The source file stayed in place; all real blobs were referenced by registered
manifests and untouched.

**Byte-identical files and dedup saving**

* GGUF shard 2 on C: and the shard 2 copy in the IQ2_XS mirror on D: are byte-identical (same
  SHA-256, 11,520,258,240 bytes). On D: that mirror copy was already two names for one file
  (`downloads\` and `installations\...\models\`), so the D: store added a third name, not a copy.
* **GGUF shard 2 and the Strata `PLE-Q4.gguf` are not identical.** They differ in size
  (11,520,258,240 vs 11,520,226,288 bytes, a 31,952-byte difference) and in hash
  (`419b9385...` vs `2d98fe1c...`). The PRD wording that Shard 2 and the PLE file are interchangeable
  does not hold for these two files, so the CAS cannot dedupe them. This needs a decision from SC117
  or Gemini (whether the PLE shard can be re-exported identically).
* The prototype's pinned manifest lists the same shard 2 hash (`419b9385...`) in 6 UD tiers
  (IQ2_XS, IQ4_XS, Q2_K_XL, Q3_K_XL, Q4_K_M, Q4_K_XL). A store keeps it once: the saving versus one
  copy per tier is 5 x 11,520,258,240 = 57,601,291,200 bytes (57.6 GB), taken from the pinned
  manifest, not by downloading anything.
* Within what was imported there are no other identical pairs.

**Originals untouched.** Size, modification time and attributes of all 9 imported originals were
identical before and after (`originals unchanged ... True`). The only change is a higher hardlink
count (for example the C: shard 2 now has 2 names, the D: mirror copy 3).

`materialize` of `tokenizer.json` and the 11.5 GB `PLE-Q4.gguf` into
`<workspace>\cas-validate\materialized\strata-engine\...` returned `Hardlinked` instantly.
`verify` of two tokenizer blobs returned `ok`. The big blobs were not re-hashed a second time.

### 2. `plan()`: only shard 1 must be fetched

Manifests written for `qwen4-35b-a3b/abliterated/ud-q4-k-xl` (the two real shards) and a hypothetical
`qwen4-35b-a3b/custom/ud-q4-k-xl-variant-b` with the same shard 2 and a fake shard 1 hash
(`SHA-256("plinth hypothetical shard 1")`), planned against the C: store.

```
variant qwen4-35b-a3b/abliterated/ud-q4-k-xl
  have      24719106144  UD-Q4_K_XL/...-00001-of-00002.gguf
  have      11520258240  UD-Q4_K_XL/...-00002-of-00002.gguf
to fetch   0 bytes            saved 36,239,364,384 bytes (36.24 GB)

variant qwen4-35b-a3b/custom/ud-q4-k-xl-variant-b
  have      11520258240  UD-Q4_K_XL/...-00002-of-00002.gguf
  FETCH     24719106144  UD-Q4_K_XL/...-00001-of-00002.gguf
total      36,239,364,384 bytes (36.24 GB)
to fetch   24,719,106,144 bytes (24.72 GB)
saved      11,520,258,240 bytes (11.52 GB)

same variant against an empty store: to fetch 36,239,364,384, saved 0
```

The Strata Compact manifest (Compact `.strata`, PLE-Q4, 4 tokenizer files) planned against the D:
store: 0 bytes to fetch, 23,022,881,457 bytes already present. Nothing was downloaded.

### 3. Build stamp for the Basalt pack

Inputs, rebuilt from the real files rather than copied from `ready.json`:

* `engine_id` `basalt`, `engine_version` `v0.6.2+5772b8e84038064f86d54643faea5e9a91197cc3`,
  `format_version` 1, `prep_flags` `--no-vision --no-draft --compat-bf16` (stored sorted).
* Sources: the two shard hashes just computed from the files (roles `weights:UD-Q4_K_XL/...`) and the
  15 converter files in `data\basalt-v070\src`, hashed now (roles `tool:<file>`).
* Cross-check against the prototype's `ready.json`: both shard hashes equal, all 15 converter hashes
  equal (0 differ).
* Artifact: the real `qwen4-35b-a3b-ud-q4-k-xl.basalt`, 36,880,329,671 bytes, recorded by size.

| Step | Result |
| --- | --- |
| `check` on the prototype pack directory (read-only; it has no `build_stamp.json`) | `MISSING not usable` (exit 3) |
| `write` into `<workspace>\cas-validate\validation\basalt-stamp` (never into the prototype) | fingerprint `d6d827b153db4b0b4c0393a6f8be0074ba55e10505aea76b264bb16e741ca4f3` |
| `check` against the real inputs | `FRESH usable d6d827b1...` (exit 0) |
| shard 1 hash changed | `STALE not usable` / `source weights:UD-Q4_K_XL/...-00001-of-00002.gguf: aeb7f031... -> aa7e3643...` (exit 2) |
| `engine_version` -> `v0.7.0+deadbeef` | `STALE` / `engine_version v0.6.2+5772b8e... -> v0.7.0+deadbeef` |
| `--no-draft` removed from flags | `STALE` / `prep_flags [--compat-bf16, --no-draft, --no-vision] -> [--compat-bf16, --no-vision]` |
| `format_version` 1 -> 2 | `STALE` / `format_version 1 -> 2` |
| `convert.py` hash changed | `STALE` / `source tool:convert.py: 80dfadd9... -> aa7e3643...` |

The 36.9 GB pack was not re-hashed. The stamp records its size, and `check` compares the size only;
its content hash in `ready.json` was not verified here. Nothing in the prototype directory was
written.

## Disk, time

| Item | Amount |
| --- | --- |
| Toolchain (rustup + cargo registry) | 838 MB on D: |
| Build output `target\` (debug and release, in the worktree, git-ignored) | 553 MB on D: |
| Both CAS stores, bytes not shared with another hardlink | 0 bytes of blobs (`bytes held only by a store: 0`) |
| Store metadata, manifests, inputs, stamp, 525-byte copy blob (deleted by gc) | about 24 KB on D:, 525 bytes on C: |
| Free-space change during the validation run | C: -2.6 MB, D: -73 KB (includes unrelated activity) |
| New disk outside the toolchain | about 553 MB, under the 1 GB limit |
| Wall time, validation script | 33 s |
| Wall time, whole task from rustup download to this report | about 20 minutes (rustup install 45 s, first debug build 50 s) |

## Limits and open points

* Import detects a source whose size or mtime changes while it is being hashed, not one edited later. Hardlinked blobs share bytes with their originals, so an in-place edit
  of an original also changes the blob. `verify` catches it (tested); nothing prevents it.
* One writer per store; no cross-process lock yet.
* `check` trusts the caller to supply the current source hashes. The next phase should read them from
  the store (blob names) so a swapped file cannot be hashed from a stale cache.
* The prototype derives its cache key from file paths as well as hashes; the new stamp does not use
  paths, so moving a file no longer forces a rebuild.
* Windows only has been exercised. The store code uses `std::fs::hard_link` and `fs4`, with no
  Windows-only API.

