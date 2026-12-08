# Build record: Plinth 0.1.0 (final, built from `main` at `bda4133`)

The setup the 0.1.0 release ships, built from `main` at `bda4133` with the updater key from `<work>\secrets`. Nothing was pushed, tagged, published or uploaded; the setup, the `.sig` and `latest.json` are kept in `<work>\release\0.1.0\` and are not in git. This is the third build of the same version: the first one (from `31affcf`) had two UI defects, the second (from `103f1b4`) fixed them, and both setups are kept next to this one as `<work>\release\0.1.0\old-31affcf\` and `old-103f1b4\`. What changed between the second and this build is in "What changed since the 103f1b4 build" below.

## Source

| | |
|---|---|
| Branch | `Scorp1o117/release-0.1.0-build-3`, from `main` at `bda4133` ("Keep engine packages aligned with the detected GPU", GPT酱's round-24 fixes) plus `9c96626` ("Engines: keep Strata listed on an Intel Arc without a package", the one fix before this build) |
| Working tree at build time | clean; `scripts/release-build.ps1` rewrites two files under `crates/plinth-desktop/gen/schemas/` (line endings only) and restores them, and the version was already 0.1.0, so `-Version 0.1.0` changed no source file; `git status` was clean again after the build |
| Engine tests at this source | `cargo test -p plinth-engines`: **685 passed, 0 failed, 5 ignored** (lib, 13 suites, doc tests) on `9c96626` |
| GPT酱's review | round 24 found 2 P1 and 2 P2, and she fixed them herself in `bda4133` (install and update pick the package matching the GPU, a Strata update keeps its backend, Windows GPU detection reads connected devices only, unknown cards lead with llama.cpp Vulkan, GGUF families only Basalt covers lead with llama.cpp); nothing is left open |
| Toolchain | rustc 1.100.1 (20ddd0171 2026-11-25), cargo 1.100.1, node v24.22.1, npm 11.19.1, PowerShell 7.6.10, Windows 10.0.26300; `CARGO_BUILD_JOBS=4` |
| `check-i18n` | ok, 1981 keys in both languages, 1269 used by name, 17 key prefixes, no CJK literal in 26 files |
| `check-evidence` / `git diff --check` | ok, 172 files clean / clean |

## The one code fix before the build (9c96626)

`recommend::seats()` dropped every engine but llama.cpp on an Intel Arc that is not BMG-G31 (a B580, say), so Strata disappeared from the list instead of saying why, against the owner's rule that an engine is never hidden. The row is now llama.cpp and then Strata with `engine_choice_no_package` ("Strata has no Windows package for this card"), the same shape Pascal/Volta and the cards no specialist compiled for already had; the module text says so, and `recommend.rs` and `tests/engine_order.rs` expect `[llama_cpp, strata]` for a B580 plus the no-package reason code. Nothing else changed in this commit.

## What changed since the `103f1b4` build

- **`b85d44e`, Gemini酱's pre-release findings and the live site**: the verified Qwen4 file set accepts both UD-Q4_K_XL shard-1 digests (before and after the 2026-12-07 MTP re-upload) everywhere it was pinned; the release texts were corrected (remote access, v0.7.1, three steps, the old-MTP upgrade, the licence statement, the RTX 5070 Ti card); `docs/third-party-licenses.md`; `bundle.homepage` (the website reaches the installer's `URLInfoAbout`/`HelpLink`), a Website row in Help > Feedback, and the site in the README and the release notes.
- **`027e170`, engine ranking and installs by card class and model family**: a hardware class (`hwclass.rs`: NVIDIA generation, AMD gfx family, Intel Arc or integrated, CPU) and a family table (`families.rs`: which engines document which `general.architecture`) decide the order instead of three fixed rows checked against nothing. On Blackwell a plain GGUF is **PolyStrata, Strata, Basalt (converted pack), llama.cpp**, and a native `.basalt` pack is **Basalt** alone. The invented VRAM floors are gone (memory is `fit`'s question); installs carry the packages each project really ships (Strata CUDA 13/12, HIP, SYCL; PolyStrata five HIP packages; pinned sizes and digests), and llama.cpp never sends an RTX 50 the CUDA 12.4 zip.
- **`6571560`**: the desktop card, engine order, tests, fixtures and text follow the new ranking.
- **`bda4133`, round 24**: the four fixes named in the table above, and Basalt runs on Plinth's own CUDA 13 runtime.
- **`9c96626`**: the Intel Arc row above.

## Build

```
pwsh -NoProfile -ExecutionPolicy Bypass -File scripts/release-build.ps1 -Version 0.1.0 `
  -SecretsDir <work>\secrets -Notes 'Plinth 0.1.0'
```

Exit 0, **275 s** as the build reports it. Log: `docs/evidence/0.1.0/build-0.1.0.log` (scrubbed; 491 `Compiling` lines; the first line names this branch and `9c96626`). The script builds `plinth-cli` → copies `target\release\plinth.exe` to `target\cli-stage\` → `tauri build --bundles nsis --config tauri.release.json` → `make-latest-json.mjs` with the public-key check. The `target\` folder was warm from the previous build but the engines, CLI and desktop crates all recompiled. The build gate was open before it started (no cargo, rustc, engine or converter process of another task was running; `<work>\tmp\gate.ps1`), and `PLINTH_MAX_NEW_BYTES=5000000000`.

## Artifact

| | |
|---|---|
| File | `Plinth_0.1.0_x64-setup.exe` (copy: `<work>\release\0.1.0\`) |
| Size | **16,214,002 bytes** (15.46 MiB); the `103f1b4` build: 16,176,650 (+37,352 for the engine ranking, round 24, the Intel seat and the site); the `31affcf` build: 16,148,497 |
| SHA-256 | **`b57768081691a0419dbd8595df877a7f8fdae912f8479969e92d910f85d02fda`** |
| Updater signature | `Plinth_0.1.0_x64-setup.exe.sig`, 436 bytes, key id `C2D89A694B2AB48B`, trusted comment `timestamp:1796715640 file:Plinth_0.1.0_x64-setup.exe version:0.1.0` (copy: `docs/evidence/0.1.0/`) |
| Authenticode | not signed (SmartScreen will warn) |
| Manifest | `latest.json`, 705 bytes, version 0.1.0, `pub_date` 2026-12-08T07:40:40Z, URL `https://github.com/Scorp1o117/plinth/releases/download/v0.1.0/Plinth_0.1.0_x64-setup.exe` (copy: `docs/evidence/0.1.0/latest.json`) |
| Installed files | `plinth-desktop.exe` 38,647,808 bytes, `plinth.exe` 19,971,072 bytes, `uninstall.exe` 189,452 bytes, `licenses\` (4 files) |
| Built with | `TAURI_SIGNING_PRIVATE_KEY` and its password read from the key files in `<work>\secrets`; neither the key nor the password is printed, logged or in git |

`latest.json` was generated and checked by `make-latest-json.mjs` during the build (its own run printed every PASS line in the log), then checked again with `tools/verify-updater-sig.mjs`: the signature and the trusted comment verify against the public key in `tauri.conf.json`, a flipped byte is rejected, and the signature embedded in `latest.json` is byte-identical to the `.sig` (`docs/evidence/0.1.0/latest-json-check.txt`).

## Install check on this PC (over the installed 0.1.0 from `103f1b4`, real profile)

Silent `Plinth_0.1.0_x64-setup.exe /S` (exit 0, 1 s, the same path the app's updater uses). `%APPDATA%\Plinth` was not touched: its 116 files have the same paths, sizes, write times and SHA-256 before and after (snapshot hash `2b0e8326bca7398f…`), and it still holds no `settings.json` and no `desktop-ui.json` (the GUI has never run against the owner's profile). The Credential Manager entries `Plinth/secret/local_management_token` (43 bytes, sha256 `42a7df5099b2…`, written 2026-12-07T13:39:47+08:00) and `Plinth/secret/remote_revoke` (2 bytes, `5f9c4ab08cac…`, written 2026-12-08T07:14:27+08:00) kept their fingerprints, sizes and write times; the user PATH kept its 13 entries; the shortcuts and the install folder are the ones they were.

Only three of the 21 compared lines differ: the two executables (to the sizes above) and the uninstall entry, which gained the website (`URLInfoAbout`, `URLUpdateInfo` and `HelpLink` are `https://plinth.sc117.org/` now; they were empty in the `103f1b4` build's entry). The uninstaller is rewritten with the same bytes and the same hash. Details: `docs/evidence/0.1.0/install-check.txt`.

## Proofs on the installed build

The proofs ran against `%LOCALAPPDATA%\Programs\Plinth\plinth-desktop.exe` (this build), each with a throw-away profile and library under `<work>\tmp\` — never the owner's profile or library, and never `<work>\models` or `<D>\Models`. `PLINTH_MAX_NEW_BYTES=5000000000`, and the gate was checked before each one. Per the owner's rule only what changed since `103f1b4` was rerun.

| Proof | Result | Time | Evidence |
|---|---|---|---|
| `tools/proof-install-0.1.0.mjs` | **74 of 74** | 208 s | `docs/evidence/0.1.0/install-proof.txt`, `screenshots/install-0.1.0/` |
| `tools/proof-hubfeatures.mjs` | **90 of 90** | 252 s | `docs/evidence/0.1.0/proof-hubfeatures.txt`, `screenshots/0.1.0/hubfeatures/` |
| `tools/proof-token.mjs` | not rerun | — | unchanged since `103f1b4`; `docs/evidence/0.1.0/proof-token.txt` is the `103f1b4` run |
| `tools/proof-monitor.mjs` | not rerun | — | unchanged since `103f1b4`; `docs/evidence/0.1.0/proof-monitor.txt` and `screenshots/0.1.0/monitor/` are the `103f1b4` run |
| `tools/proof-motion.mjs` | not rerun | — | unchanged since `103f1b4`; `docs/evidence/0.1.0/proof-motion.txt` and `screenshots/0.1.0/motion/` are the `103f1b4` run |

- **Install proof** (`proof-install-0.1.0.mjs`, the rc4 walk plus the 0.1.0 steps, now 74 checks): the setup's own GUI, the first-run tutorial (Qwen3-0.6B imported from disk by hard link, llama.cpp build linked, chat in the app and through `127.0.0.1:17870`), language switch, token, the CLI from the installed folder, the Settings "Command line" card and PATH switch, the GUI uninstall and reinstall. Two checks are new in this build:
  - **the uninstall entry carries the website**: `URLInfoAbout`, `URLUpdateInfo` and `HelpLink` are `https://plinth.sc117.org/` in the throw-away install's Windows entry (read from the registry, the GUI was not started for this);
  - **Help > Feedback lists the Website**: the row is rendered with `data-link="website"`, its button is `data-action="fb-open"` (the app's `open_url` path, no new permission) with `data-url="https://plinth.sc117.org/"`, and the backend's `feedback_info.links.website` is the same address (the page was read from the DOM, no browser was opened).
- **The engine order in the install proof was updated** from the `103f1b4` expectation to the new ranking: the Qwen4 card's shared order is now `polystrata, strata, basalt, llama_cpp` with `engine_default: polystrata`, the first reason `engine_choice_polystrata`, Basalt's reason `engine_choice_basalt_converted`, and llama.cpp last as the fallback; the Studio engine cards must list the same order, with the PolyStrata card first and the Basalt card still listed with its converted-pack text ("It converts the model once into a pack of about 37 GB, and only after you agree"). That is the only expectation in the install proof that changed shape; the rest are as they were.
- **Engine card on this RTX 50 PC** (`010-15/16`): Basalt shows **Installed v0.6.2 · Latest v0.7.1** (Plinth's pinned checksum) and `nothing_prepared` for the library's converted files, as on the `103f1b4` build; nothing was updated or converted, and no converter, python or Basalt process appeared.
- **Hub-feature proof, unchanged**: `proof-hubfeatures.mjs` encodes no engine-order expectation (it starts every model with an explicit `engine: 'llama_cpp'` and reads the estimate, history and monitor text), so there was nothing in it to update to the new order; it passed 90 of 90 on the installed build without a single change. The order is covered by the install proof's three checks above and by the CLI below instead.
- **CLI on the installed build** (throw-away profile and library, the four builds of the test libraries linked into that library):
  - `plinth engine list --json` lists llama.cpp b12971, Strata 0.1.74, PolyStrata 0.1.66 and Basalt v0.6.2 with Basalt v0.7.1 recommended (`docs/evidence/0.1.0/cli-engines.json`);
  - `plinth run --dry-run --json` on the real UD-Q4_K_XL pair (`qwen4exp`, 36.2 GB, 2 parts) prints `engine_default: polystrata` and `engine_order` = PolyStrata (`engine_choice_polystrata`, recommended), Strata (`engine_choice_strata`), Basalt (`engine_choice_basalt_converted`, level *limited*), llama.cpp (`engine_choice_fallback`, fallback); it is a preview, so `not_ready` names PolyStrata's tokenizer folder (about 0.1 GB) that a start would make first (`docs/evidence/0.1.0/cli-qwen4-engine-order.json`).
  - The same preview for the small model refuses with "no llama.cpp build available": the only llama.cpp build on this PC is the CUDA 12.4 test build (b12971-cuda12), and the new ranking does not offer a CUDA 12.4 build to an RTX 50 (ggml has no `sm_120` below CUDA 12.8). That is the intended rule, not a regression; the app started that build for the tutorial because the tutorial links it explicitly, and the chat worked.
- **One chat with a small model**: Qwen3-0.6B on llama.cpp — the engine the order picks for it (the family table has no specialist for `qwen3`, so llama.cpp alone) — answered in the app's tutorial chat and again through `127.0.0.1:17870/v1/chat/completions` with `pong` (both in `install-proof.txt`).

## What is not covered

- No Authenticode signature; SmartScreen warns.
- The setup is not published; `latest.json` points at a tag and asset that do not exist yet. The repository `Scorp1o117/plinth` is still not created.
- The real self-update from an older installed version was proven earlier on rc.4 → rc.5 (a test release); this setup was not itself delivered through the updater.
- One PC, zh-CN Windows, one RTX 5070 Ti 16 GB card; the installer's English pages were not driven on an English Windows.
- The token, monitor and motion proofs were not rerun (nothing in those areas changed since `103f1b4`); their evidence here is that build's run.
- The AMD, Intel, Pascal and unknown-card rows of the new ranking are covered by the engine tests and the desktop test, not by a run on such a card: this PC has an RTX 5070 Ti.
- One wording is still wrong and is fixed in the next build, not this one: `msg.engine_note_polystrata` in the app says PolyStrata "needs about 12 GB of free RAM to start", while the code treats the 12 GB as a note and never refuses (the release notes, the site and `msg.ram_floor` were corrected in `b85d44e`; this engine-note string was missed). The text is embedded in the installer, so it was left for a rebuild rather than changed after the build.
