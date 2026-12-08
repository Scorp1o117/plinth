# Build record: Plinth 0.1.0 (final)

The setup the 0.1.0 release ships, built from `main` at `31affcf` with the updater key from `<work>\secrets`. Nothing was pushed, tagged, published or uploaded; the setup, the `.sig` and `latest.json` are kept in `<work>\release\0.1.0\` and are not in git.

## Source

| | |
|---|---|
| Branch | `Scorp1o117/release-0.1.0-build`, from `main` at `31affcfe101e49c2af7db88f46acc3184cd59998` ("Merge round 18: a saved draft model is a reference resolved only for the engine that reads drafts", 2026-12-08 06:56:49 +08:00) |
| Working tree at build time | clean; `scripts/release-build.ps1` rewrites two files under `crates/plinth-desktop/gen/schemas/` (line endings only) and restores them, and the version was already 0.1.0, so `-Version 0.1.0` changed no source file |
| Workspace tests at this commit | 1130 passed, 0 failed, 8 ignored (`<work>\tmp\fulltest-r19.log`) |
| GPT review | passed round 19 on `31affcf` (`<work>\tmp\review-gpt-final19.md`) |
| `check-i18n` | ok, 1973 keys in both languages, no CJK literal in 25 files |

## Build

```
pwsh -NoProfile -ExecutionPolicy Bypass -File scripts/release-build.ps1 -Version 0.1.0 `
  -SecretsDir <work>\secrets -Notes 'Plinth 0.1.0'
```

Exit 0, **362 s** (363 s wall). Log: `docs/evidence/0.1.0/build-0.1.0.log` (scrubbed; 491 `Compiling` lines). The script builds `plinth-cli` → copies `target\release\plinth.exe` to `target\cli-stage\` → `tauri build --bundles nsis --config tauri.release.json` → `make-latest-json.mjs` with the public-key check. Free RAM before the build was 14.4 GB and no cargo, rustc, engine or converter process of another task was running (gate check in `<work>\tmp\gate.ps1`).

## Artifact

| | |
|---|---|
| File | `Plinth_0.1.0_x64-setup.exe` (copy: `<work>\release\0.1.0\`) |
| Size | **16,148,497 bytes** (15.40 MiB); rc4: 15,324,569 (+823,928: rounds 10 to 18 and the test/Docs changes) |
| SHA-256 | **`ad2946f3e2764930576817cd71a3bc4224ab50f46161681fb2d9e7b968043d78`** |
| Updater signature | `Plinth_0.1.0_x64-setup.exe.sig`, 436 bytes, key id `C2D89A694B2AB48B`, trusted comment `timestamp:1796685123 file:Plinth_0.1.0_x64-setup.exe version:0.1.0` (copy: `docs/evidence/0.1.0/`) |
| Authenticode | not signed (SmartScreen will warn) |
| Manifest | `latest.json`, 705 bytes, version 0.1.0, `pub_date` 2026-12-07T23:12:03Z, URL `https://github.com/Scorp1o117/plinth/releases/download/v0.1.0/Plinth_0.1.0_x64-setup.exe` (copy: `docs/evidence/0.1.0/latest.json`) |
| Installed files | `plinth-desktop.exe` 38,481,920 bytes, `plinth.exe` 19,881,472 bytes, `uninstall.exe` 189,444 bytes, `licenses\` (4 files) |

`latest.json` was checked with `tools/verify-updater-sig.mjs` (not just generated): the signature and the trusted comment verify against the public key in `tauri.conf.json`, a flipped byte is rejected, and the signature embedded in `latest.json` is byte-identical to the `.sig` (`docs/evidence/0.1.0/latest-json-check.txt`).

## Install check on this PC (over the installed 0.1.0-rc.5, real profile)

Silent `Plinth_0.1.0_x64-setup.exe /S` (exit 0, 3 s). The Windows entry and both executables went from `0.1.0-rc.5` to `0.1.0`; `plinth.exe --version` prints `plinth 0.1.0`. `%APPDATA%\Plinth\settings.json` (SHA-256 `34fe2603…849684cf7`) and `desktop-ui.json` (`160880f6…6ab07d7`) were the same before and after, and the Credential Manager entries (`Plinth/secret/local_management_token`, `remote_revoke`) kept their fingerprints, sizes and write times. Details: `docs/evidence/0.1.0/install-check.txt`.

One accident, restored: reading the version by starting `plinth-desktop.exe --version` (the GUI ignores the flag and opens) ran the earlier-Plinth import once at 07:14 local, which wrote `settings.json`, `desktop-ui.json` and `migration-progress.json` and a `backup-0.3\` copy. Those four entries are moved to `<work>\tmp\selfupdate\profile-backup-0.1.0\`; `%APPDATA%\Plinth` holds again exactly what it held before 07:14 (the old `data\`, `Local State`, `Preferences` and the webview caches, no settings files). The same launch wrote `Plinth/secret/remote_revoke` (2 bytes, 2026-12-07T23:14:27Z); the install did not touch it.

## Proofs on the installed build

All proofs ran against `%LOCALAPPDATA%\Programs\Plinth\plinth-desktop.exe` (the installed 0.1.0), each with its own throw-away profile and library under `<work>\tmp\release-0.1.0\proof\` — never the owner's profile or library. `PLINTH_MAX_NEW_BYTES=5000000000` for all of them.

| Proof | Result | Evidence |
|---|---|---|
| `tools/proof-install-0.1.0.mjs` | **72 of 72** | `docs/evidence/0.1.0/install-proof.txt`, `screenshots/install-0.1.0/` (incl. `010-15/16` Basalt card, `010-17` Qwen4 card, `010-18` Studio engine cards) |
| `tools/proof-token.mjs` | **25 of 25** | `docs/evidence/0.1.0/proof-token.txt`, `screenshots/0.1.0/token/` |
| `tools/proof-monitor.mjs` | **51 of 51** | `docs/evidence/0.1.0/proof-monitor.txt`, `screenshots/0.1.0/monitor/` |
| `tools/proof-hubfeatures.mjs` | **78 of 90** (12 failures, below) | `docs/evidence/0.1.0/proof-hubfeatures.txt`, `screenshots/0.1.0/hubfeatures/` |

- **Install proof** (`proof-install-0.1.0.mjs`, the rc4 walk plus the 0.1.0 steps): the setup's own GUI, the first-run tutorial (Qwen3-0.6B imported from disk by hard link, llama.cpp build linked, chat in the app and through `127.0.0.1:17870`), language switch, token, the CLI from the installed folder (`--help`, `hw --json`, `status --json` seeing the app's gateway, `status --json` exit 3 with the app closed, `stop` refused with the `--model-only` hint, `stop --model-only` unloading the app's model, `serve` unable to take the app's port, `models list` using the app's library and saying so), the Settings "Command line" card and the PATH switch (off → on → off byte for byte, kept over a silent `/UPDATE`, removed by the uninstaller), the GUI uninstall (program, shortcuts, Windows entry, PATH entry; settings, library and Credential Manager entry stay) and the GUI reinstall (settings, language, token and library back; tutorial does not open again).
- **Engine card on this RTX 50 PC** (`010-15/16`): Basalt shows **Installed v0.6.2 · Latest v0.7.1** (Plinth's pinned checksum) and the library's converted-file state. rc3 showed `needs conversion (requantize)` for the v0.6.2 pack in `engines-test-library-prep\derived\basalt`; that ~38 GB pack was removed after rc3, so the same code reports `nothing_prepared` here ("Nothing was converted for the installed build, so nothing can stop working"). Both are correct states; the requantize figures (Q6_K → Q8_0, 24 tensors, 45.2 GB, about 10 min) stay covered by the engine tests and the rc3 proof. Nothing was updated or converted: no converter, python or Basalt process appeared and the prepared folders were unchanged.
- **Engine order** (`010-17/18`, `docs/evidence/0.1.0/engine-order.json`): the Qwen4 card's shared order is `basalt, polystrata, strata, llama_cpp` with `engine_default: basalt` and the reason `engine_choice_basalt` ("RTX 50: Basalt's NVFP4 kernels are built for this card"), llama.cpp last as the fallback; the Studio engine cards list the same order in the same reason words.
- **GitHub and the engine card:** without a token the update check hit GitHub's unauthenticated limit (60 requests an hour; several proof runs and probes used it up) and the card said "GitHub could not be reached". The recorded run passed the owner's own `GITHUB_TOKEN` in the proof process (the owner's token from `gh`, never printed, never written to any file) so the card could read the pinned release; the app sends a token only to `api.github.com`.
- **CLI from the installed folder** (nothing running): `plinth --help` exit 0, `plinth hw --json` exit 0 (Ryzen 7 9800X3D, 16 cores, CUDA 13.5), `plinth status --json` **exit 3** with `running: false` (`docs/evidence/0.1.0/cli-help.txt`, `cli-hw.json`, `cli-status-stopped.json`). `plinth run --dry-run --json` on the real Qwen4 GGUF reports architecture `qwen4exp`, 36.2 GB, 2 parts and the engine order `basalt,polystrata,strata,llama_cpp` with llama.cpp as the fallback (`cli-qwen4-engine-order.json`). Without `--engine` it refuses: no Basalt build is available on this PC.

## The 12 hub-feature checks that fail on this build

`tools/proof-hubfeatures.mjs` passed 90 of 90 at rc3; it was not rerun for rc4 or rc5. On 0.1.0 it fails these, all reproducible:

1. **Auto-load origin (4 checks)**: after a request auto-loads a model, the workspace/monitor show `origin: external` instead of `auto` and no "自动加载" badge, and a second request for another allowed model gets the right 409 but the UI still shows the first model as `starting`/external. Cause: the monitor's `sync_instance` turns a load it did not start into `starting`/`external` when the metrics service reports `Loading`; when the metrics service reports `Ready` it asks `Host::running()` for the origin, and if the Host has not published the running model yet it gets `None` and makes no further attempt (no further `State` event is guaranteed). The Host publishes after the native-API probe (and after the round-13 brief wait for a crashed instance), so the window is wide enough to hit on a fast model. Not fixed here: the build is pinned to `31affcf`; the fix is a retry (or a small wait) in `sync_instance`/`running_from_host`, or publishing the running model before the `Ready` state is reported.
2. **Tuning page save bar (6 checks, two window sizes, two themes)**: the last row, "同时处理的请求数" (`tuning.requests_at_once`), is cut 6.5 px by the opaque save bar at 1280×800 and 1280×720. The row was added by **Limits A** (`8ba0166`, after rc3); the page's bottom padding was not grown with it. Not fixed here for the same reason; the fix is a few pixels of `padding-bottom` on the tuning page.

Everything else the hub-feature proof covers passed, including launch profiles, vision, download estimates, the speed test, remote access, the history table and the Help/feedback layout.

## What is not covered

- No Authenticode signature; SmartScreen warns.
- The setup is not published; `latest.json` points at a tag and asset that do not exist yet. The repository `Scorp1o117/plinth` is still not created.
- The real self-update from an older installed version was proven earlier on rc.4 → rc.5 (a test release); this final setup was not itself delivered through the updater.
- One PC, zh-CN Windows, one RTX 5090-class card; the installer's English pages were not driven on an English Windows.
- The two defects above; the release is safe to install and run, but those two UI states are wrong until a follow-up build.
