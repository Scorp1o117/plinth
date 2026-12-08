# Build record: Plinth 0.1.0 (built from `main` at `bda4133` plus `4b57943`)

The setup the 0.1.0 release ships, built from `main` at `bda4133` with `4b57943` on top, with the updater key from `<work>\secrets`. Nothing was pushed, tagged, published or uploaded; the setup, the `.sig` and `latest.json` are kept in `<work>\release\0.1.0\` and are not in git. This is the fourth build of the same version: `31affcf` (two UI defects), `103f1b4` (fixed them), `bda4133` (engine ranking, round 24), and this one, which fixes two rules the owner set and the previous record left open. The three earlier setups are kept next to it as `<work>\release\0.1.0\old-31affcf\`, `old-103f1b4\` and `old-bda4133\`. What changed between `bda4133` and this build is in "What changed in 4b57943" below.

## Source

| | |
|---|---|
| Branch | `Scorp1o117/release-0.1.0-build-3`, `bda4133` ("Keep engine packages aligned with the detected GPU", GPT酱's round-24 fixes) plus `4b57943` ("Engines: use the CUDA 12.4 build a person has on an RTX 50, and never block on free RAM", the one fix before this build) |
| Working tree at build time | clean (`4b57943`); `scripts/release-build.ps1` rewrites two files under `crates/plinth-desktop/gen/schemas/` (line endings only) and restores them, and the version was already 0.1.0, so `-Version 0.1.0` changed no source file; `git status` was clean again after the build |
| Tests of the changed crates | `plinth-engines` **687 passed, 0 failed, 5 ignored** (lib 497, its 12 suites and doc), `plinth-core` 77, `plinth-cli` 55 in its 9 green test binaries, `plinth-desktop` 148. `plinth-cli`'s `ctrl_c` integration test fails in this shell (the process never receives the console Ctrl-C), as it did before this change and as `027e170` notes |
| Toolchain | rustc 1.100.1 (20ddd0171 2026-11-25), cargo 1.100.1, node v24.22.1, npm 11.19.1, PowerShell 7.6.10, Windows 10.0.26300; `CARGO_BUILD_JOBS=4` |
| `check-i18n` | ok, 1979 keys in both languages, 1266 used by name, 17 key prefixes, no CJK literal in 26 files |
| `check-evidence` / `git diff --check` | ok, 176 files clean / clean |

## What changed in `4b57943`

1. **A llama.cpp build the person already has is used on an RTX 50, with a warning.** The catalog still never picks the CUDA 12.4 zip for a Blackwell card (it has no sm_120 code; ggml adds `120a-real` only from CUDA 12.8), but the build does run: its compute_90 PTX is JIT-compiled by the driver for sm_120, which is how the app's chat had already worked on this PC. Before this commit `compatible_package` was false for it, so `plinth run --dry-run` answered "no llama.cpp build available" and the app would have downloaded CUDA 13 over a working build. Now `catalog::runs_through_ptx_jit` / `ptx_jit_warning` say when that is the case (Blackwell, driver 551.78 or newer) with the coded warning `engine_build_ptx_jit`; `install::usable_build` is `compatible_package` plus that case; the CLI selects and imports with it (the recommended backend still wins), emits the warning in `warnings` and the reason code in `notices`, and the desktop's `build_info`/`ensure_build` and the Studio's build lists use it too. `adapter::plan_for_hardware` falls back to such a build and puts the warning in the plan, so the Host, the prepare page and the CLI all say it. The comment and doc that said the 12.4 build "cannot run on the card" now say what is true.
2. **Free RAM is a note, never a gate.** `msg.engine_note_polystrata` said PolyStrata "needs about 12 GB of free RAM to start"; it is the figure the verified run had. The Studio's engine row disabled itself (and said "Not enough free memory. Close some programs and come back.") when free RAM was below the figure, `msg.qeng_ram_shortfall` said the engine "cannot start now", and the prepare page's badge said "Not enough memory" for a plan that failed on disk. All three are gone: the row stays usable, the shortfall is a sentence next to the figure ("less free memory than the verified run had … it still starts; loading can page from disk and take longer"), and the badge only reports what stopped the plan. The strings that no longer meant anything are removed. The zh text says the same, with no full stop.

## Build

```
pwsh -NoProfile -ExecutionPolicy Bypass -File scripts/release-build.ps1 -Version 0.1.0 `
  -SecretsDir <work>\secrets -Notes 'Plinth 0.1.0'
```

Exit 0, **190 s** (the `target\` folder was warm from the last build and only the four changed crates recompiled; 10 `Compiling` lines). Log: `docs/evidence/0.1.0/build-0.1.0.log` (committed with `git add -f`, since the repository ignores `*.log`; scrubbed, and its first line names this branch and `4b57943`). The script builds `plinth-cli` → copies `target\release\plinth.exe` to `target\cli-stage\` → `tauri build --bundles nsis --config tauri.release.json` → `make-latest-json.mjs` with the public-key check. The build gate was open before it started, and `PLINTH_MAX_NEW_BYTES=5000000000`.

## Artifact

| | |
|---|---|
| File | `Plinth_0.1.0_x64-setup.exe` (copy: `<work>\release\0.1.0\`) |
| Size | **16,237,038 bytes** (15.48 MiB); the `bda4133` build: 16,214,002 (+23,036 for the new warning code, its texts and the removed strings); the `103f1b4` build: 16,176,650; the `31affcf` build: 16,148,497 |
| SHA-256 | **`192353304eef5807f9be1cdad77059c6e5ada8fc8d738f08e65176bce4a006b7`** |
| Updater signature | `Plinth_0.1.0_x64-setup.exe.sig`, 436 bytes, key id `C2D89A694B2AB48B`, trusted comment `timestamp:1796718893 file:Plinth_0.1.0_x64-setup.exe version:0.1.0` (copy: `docs/evidence/0.1.0/`) |
| Authenticode | not signed (SmartScreen will warn) |
| Manifest | `latest.json`, 705 bytes, version 0.1.0, `pub_date` 2026-12-08T08:34:53Z, URL `https://github.com/Scorp1o117/plinth/releases/download/v0.1.0/Plinth_0.1.0_x64-setup.exe` (copy: `docs/evidence/0.1.0/latest.json`) |
| Installed files | `plinth-desktop.exe` 38,631,936 bytes, `plinth.exe` 20,051,968 bytes, `uninstall.exe` 189,452 bytes (rewritten with the same bytes), `licenses\` (4 files) |
| Built with | `TAURI_SIGNING_PRIVATE_KEY` and its password read from the key files in `<work>\secrets`; neither the key nor the password is printed, logged or in git |

`latest.json` was generated and checked by `make-latest-json.mjs` during the build, then checked again with `tools/verify-updater-sig.mjs`: the signature and the trusted comment verify against the public key in `tauri.conf.json`, a flipped byte is rejected, and the signature embedded in `latest.json` is byte-identical to the `.sig` (`docs/evidence/0.1.0/latest-json-check.txt`).

## Install check on this PC (over the installed 0.1.0 from `bda4133`, real profile)

Silent `Plinth_0.1.0_x64-setup.exe /S` (exit 0, 1 s, the same path the app's updater uses). Two of the 21 compared lines differ, both program files (the two executables above); nothing that must not change did: `%APPDATA%\Plinth` has its 116 files before and after with the same paths, sizes, write times and SHA-256 (snapshot `2b0e8326bca7398f…`) and still no `settings.json` or `desktop-ui.json`, the two Credential Manager entries kept their fingerprints, sizes and write times (`local_management_token` 43 bytes `42a7df5099b2…`, `remote_revoke` 2 bytes `5f9c4ab08cac…`), the user PATH kept its 13 entries (same hash), and the shortcuts, the install folder and the uninstall entry (`0.1.0`, `URLInfoAbout`/`URLUpdateInfo`/`HelpLink` = `https://plinth.sc117.org/`) are the ones they were. Details: `docs/evidence/0.1.0/install-check.txt`.

The install check's own summary line had a counting bug (`$deep.Count` on a single number is always 1); the line is corrected to 0 there, and the two differing lines it lists are the two program files.

The installer proof's own reinstall step installs into its throw-away folder, so after it the real setup was run again (`/S /D=%LOCALAPPDATA%\Programs\Plinth`, exit 0). The Windows entry (`InstallLocation`, `UninstallString`, website fields), the `SC117` marker and both shortcuts point at `%LOCALAPPDATA%\Programs\Plinth` again, with the same two executables as above (38,631,936 and 20,051,968 bytes). The profile check was repeated after that and is unchanged.

## Proofs on the installed build

The proofs ran against `%LOCALAPPDATA%\Programs\Plinth\plinth-desktop.exe` (this build), each with a throw-away profile and library under `<work>\tmp\` — never the owner's profile or library, and never `<work>\models` or `<D>\Models`. `PLINTH_MAX_NEW_BYTES=5000000000`, and the gate was checked before each one. Per the owner's rule only what changed was rerun.

| Proof | Result | Time | Evidence |
|---|---|---|---|
| `tools/proof-install-0.1.0.mjs` | **74 of 74** | 203 s | `docs/evidence/0.1.0/install-proof.txt`, `screenshots/install-0.1.0/` |
| CLI preview, small model | **exit 0**, warning + `engine_build_ptx_jit` | — | `docs/evidence/0.1.0/cli-small-preview.txt` |
| CLI preview, Qwen4 pair | **exit 0**, the same order with its reason codes | — | `docs/evidence/0.1.0/cli-qwen4-engine-order.txt`, `cli-engines.json` |
| `tools/proof-hubfeatures.mjs` | not rerun | — | nothing it covers changed in `4b57943`; the last run on this installer family is build-3's (`screenshots/0.1.0/hubfeatures/`, `docs/evidence/0.1.0/proof-hubfeatures.txt`) |
| `tools/proof-token.mjs`, `tools/proof-monitor.mjs`, `tools/proof-motion.mjs` | not rerun | — | nothing in their areas changed since `103f1b4`; their evidence here is that build's run |

- **Installer proof** (the rc4 walk plus the 0.1.0 steps): the setup's own GUI, the first-run tutorial (Qwen3-0.6B imported from disk by hard link, the llama.cpp build this PC has linked, chat in the app and through `127.0.0.1:17870`), language switch, the Help > Feedback Website row, token, the CLI from the installed folder, the Settings "Command line" card and PATH switch, the engine cards (order `polystrata, strata, basalt, llama_cpp` with `polystrata` the default and Basalt's converted-pack text, Basalt v0.6.2 against v0.7.1 with `nothing_prepared`), the GUI uninstall and reinstall. Nothing in it needed changing for this build.
- **The chat with the small model** is in that proof: Qwen3-0.6B on llama.cpp b12971 (CUDA 12.4) — the engine the order picks for it and the build this PC has — answered in the app and again with `pong` through `127.0.0.1:17870`. That is the same build the CLI preview now accepts with the warning.
- **CLI preview, small model** (`plinth run --dry-run --json`, throw-away profile and library): exit 0, `ready: true`, the command line names `engines\llama_cpp\b12971-cuda12\llama-server.exe`, `warnings` carries "llama.cpp b12971 (CUDA 12.4) has no kernels for this Blackwell card … the driver compiles the PTX it ships … CUDA 13 or Vulkan is the better one", and `notices` carries `{"code":"engine_build_ptx_jit","params":{"version":"b12971"}}`. Before `4b57943` the same command exited 1 with "no llama.cpp build available".
- **CLI preview, Qwen4 pair**: `engine_default: polystrata`, order PolyStrata (`engine_choice_polystrata`), Strata (`engine_choice_strata`), Basalt (`engine_choice_basalt_converted`, level *limited*), llama.cpp (`engine_choice_fallback`, fallback); `not_ready` names PolyStrata's tokenizer folder, which a start would make first.
- **`plinth engine list --json`** lists llama.cpp b12971, Strata 0.1.74, PolyStrata 0.1.66 and Basalt v0.6.2 (v0.7.1 recommended).

## What is not covered

- No Authenticode signature; SmartScreen warns.
- The setup is not published; `latest.json` points at a tag and asset that do not exist yet. The repository `Scorp1o117/plinth` is still not created.
- The real self-update from an older installed version was proven earlier on rc.4 → rc.5 (a test release); this setup was not itself delivered through the updater.
- One PC, zh-CN Windows, one RTX 5070 Ti 16 GB card; the installer's English pages were not driven on an English Windows.
- The CUDA 12.4 JIT route was proven on this PC only; the unit tests cover the Blackwell/driver/other-card cases.
- The hub-feature, token, monitor and motion proofs were not rerun (nothing in those areas changed); their evidence here is the earlier runs named above.
