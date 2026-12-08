# Build record: Plinth 0.1.0 (final, built from `main` at `103f1b4`)

The setup the 0.1.0 release ships, built from `main` at `103f1b4` with the updater key from `<work>\secrets`. Nothing was pushed, tagged, published or uploaded; the setup, the `.sig` and `latest.json` are kept in `<work>\release\0.1.0\` and are not in git. This is the second build of the same version: the first one (from `31affcf`) had two UI defects found by the hub-feature proof, and its setup is kept next to this one as `<work>\release\0.1.0\old-31affcf\`. What changed between the two builds is in "What changed since the first build" below.

## Source

| | |
|---|---|
| Branch | `Scorp1o117/release-0.1.0-build-2`, from `main` at `103f1b4981d5e9ad4827258c31b12580be632752` ("Evidence: the four proofs rerun on the merged motion", 2026-12-08 12:22:08 +08:00; the commit adds only proof logs and screenshots on top of the merged motion `a2cff8e`, so the code is `a2cff8e`) |
| Working tree at build time | clean; `scripts/release-build.ps1` rewrites two files under `crates/plinth-desktop/gen/schemas/` (line endings only) and restores them, and the version was already 0.1.0, so `-Version 0.1.0` changed no source file; `git status` was clean again after the build |
| Workspace tests | 1149 passed, 0 failed, 8 ignored on `a2cff8e` (the same code; `<work>\tmp\fulltest-r25.log`, 12:07 to 12:09 on 2026-12-08) |
| Dev-build proofs at this source | `proof-hubfeatures` 90/90, `proof-motion` 35/35, `proof-monitor` 53/53, `proof-token` 25/25 (`103f1b4`) |
| GPT酱's review | passed through round 23 on `main` (rounds 20 to 22 rebuilt the monitor's takeover, round 23 is her own fix on `5127d21`); no P1 or P2 is left |
| Toolchain | rustc 1.100.1 (20ddd0171 2026-11-25), cargo 1.100.1, node v24.22.1, npm 11.19.1, PowerShell 7.6.10, Windows 10.0.26300; `CARGO_BUILD_JOBS=4` |
| `check-i18n` | ok, 1973 keys in both languages, 1267 used by name, 17 key prefixes, no CJK literal in 26 files |
| `check-evidence` / `git diff --check` | ok, 171 files clean / clean |

## Build

```
pwsh -NoProfile -ExecutionPolicy Bypass -File scripts/release-build.ps1 -Version 0.1.0 `
  -SecretsDir <work>\secrets -Notes 'Plinth 0.1.0'
```

Exit 0, **353 s** (354 s wall). Log: `docs/evidence/0.1.0/build-0.1.0.log` (scrubbed; 491 `Compiling` lines). The script builds `plinth-cli` → copies `target\release\plinth.exe` to `target\cli-stage\` → `tauri build --bundles nsis --config tauri.release.json` → `make-latest-json.mjs` with the public-key check. Every crate was rebuilt from scratch in this worktree (no `target\` before the run, so the 353 s are a cold build, not the warm one the first build measured). Free RAM before the build was 14.1 GB and no cargo, rustc, engine or converter process of another task was running (gate check in `<work>\tmp\gate.ps1`, `PLINTH_MAX_NEW_BYTES=5000000000`).

## Artifact

| | |
|---|---|
| File | `Plinth_0.1.0_x64-setup.exe` (copy: `<work>\release\0.1.0\`) |
| Size | **16,176,650 bytes** (15.43 MiB); the first build from `31affcf`: 16,148,497 bytes (+28,153 for rounds 20 to 23, the two proof fixes and the motion work); rc4: 15,324,569 |
| SHA-256 | **`d0655b138f5c544461ab401a198a53a2bc326834d9223b182d38fb9f05e38604`** |
| Updater signature | `Plinth_0.1.0_x64-setup.exe.sig`, 436 bytes, key id `C2D89A694B2AB48B`, trusted comment `timestamp:1796704629 file:Plinth_0.1.0_x64-setup.exe version:0.1.0` (copy: `docs/evidence/0.1.0/`) |
| Authenticode | not signed (SmartScreen will warn) |
| Manifest | `latest.json`, 705 bytes, version 0.1.0, `pub_date` 2026-12-08T04:37:09Z, URL `https://github.com/Scorp1o117/plinth/releases/download/v0.1.0/Plinth_0.1.0_x64-setup.exe` (copy: `docs/evidence/0.1.0/latest.json`) |
| Installed files | `plinth-desktop.exe` 38,606,336 bytes, `plinth.exe` 19,933,184 bytes, `uninstall.exe` 189,452 bytes, `licenses\` (4 files) |
| Built with | `TAURI_SIGNING_PRIVATE_KEY` and its password read from the key files in `<work>\secrets`; neither the key nor the password is printed, logged or in git |

`latest.json` was generated and checked by `make-latest-json.mjs` during the build, then checked again with `tools/verify-updater-sig.mjs`: the signature and the trusted comment verify against the public key in `tauri.conf.json`, a flipped byte is rejected, and the signature embedded in `latest.json` is byte-identical to the `.sig`. The run printed:

```
public key id (tauri.conf.json): C2D89A694B2AB48B
signature key id:                C2D89A694B2AB48B
file signature verifies:          true
trusted comment signature verifies: true
one flipped byte is rejected:     true
```

## Install check on this PC (over the installed 0.1.0 from `31affcf`, real profile)

Silent `Plinth_0.1.0_x64-setup.exe /S` (exit 0, 1 s, the same path the app's updater uses). `%APPDATA%\Plinth` was not touched: its 116 files have the same paths, sizes, write times and SHA-256 before and after (snapshot hash `2b0e8326bca7398f…`), and it still holds no `settings.json` and no `desktop-ui.json` (this PC has never run the GUI against the owner's profile). The Credential Manager entries `Plinth/secret/local_management_token` (43 bytes, sha256 `42a7df5099b2…`, written 2026-12-07T13:39:47+08:00) and `Plinth/secret/remote_revoke` (2 bytes, `5f9c4ab08cac…`, written 2026-12-08T07:14:27+08:00) kept their fingerprints, sizes and write times; the user PATH kept its 13 entries. Only the three program files changed, to the sizes above. Details: `docs/evidence/0.1.0/install-check.txt`.

The install also put the Windows entry, the two shortcuts and `HKCU\Software\SC117\Plinth` back to `%LOCALAPPDATA%\Programs\Plinth`. They were still pointing at the throw-away folder the first build's installer proof ended in (`<work>\tmp\release-0.1.0\proof\install-0.1.0\app`), so that "installed 0.1.0" was first installed back into the per-user folder (same silent command) and then the new setup installed over it, which is the transition the evidence lists.

## Proofs on the installed build

All proofs ran against `%LOCALAPPDATA%\Programs\Plinth\plinth-desktop.exe` (the installed build from `103f1b4`), each with its own throw-away profile and library under `<work>\tmp\` — never the owner's profile or library, and never `<work>\models`, `<D>\Models` or the prototype folder. `PLINTH_MAX_NEW_BYTES=5000000000` for all of them, and the gate was checked before each one. `PLINTH_EXE` points the proof tools at the installed program; `proof-motion` and the others attach to it over the WebView2 debug port, the same way they attach to a dev build.

| Proof | Result | Time | Evidence |
|---|---|---|---|
| `tools/proof-install-0.1.0.mjs` | **72 of 72** | 304 s | `docs/evidence/0.1.0/install-proof.txt`, `screenshots/install-0.1.0/` (incl. `010-15/16` Basalt card, `010-17` Qwen4 card, `010-18` Studio engine cards) |
| `tools/proof-token.mjs` | **25 of 25** | 18 s | `docs/evidence/0.1.0/proof-token.txt`, `screenshots/0.1.0/token/` |
| `tools/proof-monitor.mjs` | **51 of 51** | 126 s | `docs/evidence/0.1.0/proof-monitor.txt`, `screenshots/0.1.0/monitor/` (46 pictures) |
| `tools/proof-hubfeatures.mjs` | **90 of 90** | 215 s | `docs/evidence/0.1.0/proof-hubfeatures.txt`, `screenshots/0.1.0/hubfeatures/` |
| `tools/proof-motion.mjs` | **35 of 35** | 172 s | `docs/evidence/0.1.0/proof-motion.txt`, `docs/evidence/0.1.0/motion-report.json`, `screenshots/0.1.0/motion/` (26 sheets) |

- **Install proof** (`proof-install-0.1.0.mjs`, the rc4 walk plus the 0.1.0 steps): the setup's own GUI, the first-run tutorial (Qwen3-0.6B imported from disk by hard link, llama.cpp build linked, chat in the app and through `127.0.0.1:17870`), language switch, token, the CLI from the installed folder (`--help`, `hw --json`, `status --json` seeing the app's gateway, `status --json` exit 3 with the app closed, `stop` refused with the `--model-only` hint, `stop --model-only` unloading the app's model, `serve` unable to take the app's port, `models list` using the app's library and saying so), the Settings "Command line" card and the PATH switch (off → on → off byte for byte, kept over a silent `/UPDATE`, removed by the uninstaller), the GUI uninstall (program, shortcuts, Windows entry, PATH entry; settings, library and Credential Manager entry stay) and the GUI reinstall (settings, language, token and library back; tutorial does not open again). The chat is the "one chat with a small model": `用一句话介绍你自己` answered in the app, and `Reply with the single word: pong` answered `pong` over `127.0.0.1:17870`.
- **Engine card on this RTX 50 PC** (`010-15/16`): Basalt shows **Installed v0.6.2 · Latest v0.7.1** (Plinth's pinned checksum) and the library's converted-file state. rc3 showed `needs conversion (requantize)` for the v0.6.2 pack in `engines-test-library-prep\derived\basalt`; that ~38 GB pack was removed after rc3, so the same code reports `nothing_prepared` here ("Nothing was converted for the installed build, so nothing can stop working"). Both are correct states; the requantize figures (Q6_K → Q8_0, 24 tensors, 45.2 GB, about 10 min) stay covered by the engine tests and the rc3 proof. Nothing was updated or converted: no converter, python or Basalt process appeared and the prepared folders (paths, sizes, write times) were unchanged.
- **Engine order** (`010-17/18`, `docs/evidence/0.1.0/engine-order.json`): the Qwen4 card's shared order is `basalt, polystrata, strata, llama_cpp` with `engine_default: basalt` and the reason `engine_choice_basalt` ("RTX 50: Basalt's NVFP4 kernels are built for this card"), llama.cpp last as the fallback; the Studio engine cards list the same order in the same reason words, Basalt first and selected.
- **GitHub and the engine card:** the recorded run passed the owner's own `GITHUB_TOKEN` in the proof process (the token from `gh`, never printed, never written to any file) so the card could read the pinned release without GitHub's unauthenticated limit; the app sends a token only to `api.github.com`.
- **Monitor proof**: 51 checks rather than the 53 of the dev-build run, because the two firewall-confirm checks only run when the port has no firewall rule yet and this PC already has one for the installed program (the proof says so: "firewall rule already exists or not checkable; the button is not shown: true"). 51 of 51 passed, including the sample-rate budget with the motion number tweens counted apart (`21 mutation batches, 30 value-tween batches in 20 s`), the minimised-window pause, remote access on and off without a restart, the history table and the CSV export.
- **Hub-feature proof**: 90 of 90, including the four auto-load-origin checks and the six save-bar checks that failed on the first build (see below).
- **Motion proof**: 35 of 35 against the installed program: 12 interactions in both themes at 0.1× playback (rail indicator, screen switch, button press, switch, dialog open/close, toast, accordion, progress retarget, model badge, monitor update) plus the website hero, a section reveal and the reduced-motion paths. It attached to the installed release build over the WebView2 debug port without changes. The contact sheets are in `screenshots/0.1.0/motion/`; `screenshots/motion/` and `site/screenshots/motion/` keep the sheets committed with the motion change (`103f1b4`), which come from the same code.

## The two defects of the first build are fixed

`tools/proof-hubfeatures.mjs` passed 78 of 90 on the first build (`31affcf`) and passes **90 of 90** here:

1. **Auto-load origin (4 checks)**: after a request auto-loads a model, the workspace and monitor now show `origin: auto` and the "自动加载" badge, and a second request for another allowed model gets its 409 without leaving the first model stuck in `starting`/external. Fixed by `bb4a5c3`: the Host announces the model it publishes (a publish watch), so the monitor no longer has to ask `Host::running()` at the one moment it may still be empty. The proof: "the UI knows it was an auto-load (origin auto)", "workspace shows the 自动加载 badge", "monitor shows the 自动加载 badge".
2. **Tuning page save bar (6 checks, two window sizes, two themes)**: the last row, "同时处理的请求数", is no longer cut by the save bar. The same commit stops a closed `details` from laying its content out under the save bar. The proof: `partial: []` and `under: []` at 1280×800 and 1280×720 in both themes.

## What changed since the first build (`31affcf` → `103f1b4`)

- **The two proof defects above** (`be31aba` / `bb4a5c3`).
- **The monitor's takeover, rebuilt in review rounds 20 to 22** (`241b1a5`, `4e072e7`, `22a8ff9`): every monitor write is one check-and-set under the page lock; a model the monitor took over ends with its Host publish generation, and a sync paused in the memory read never overwrites a newer UI state; the takeover rests on three invariants (page owner, engine instance id on the metrics events, the last end reason kept in the publish), and a start or stop begun during the memory read wins.
- **Round 23** (`9143e92`): a finished UI error, or a UI run that ended outside the Host, is reconciled with the Host's current publish instead of leaving the page on a stale state.
- **Motion, in the app and on the site** (`ecc3d7e`, `a2cff8e`): one motion-token scale in `design/tokens/tokens.json` (five durations from 90 ms to 640 ms, decelerate/accelerate/on-screen easings, three sampled springs, distances, a stagger); `js/motion.js` with FLIP for the rail indicator and keyed lists, screen entrances from the side of travel, the segmented-control pill, dialogs that leave the way they came in, gravity toasts, a monotone number tween and a badge crossfade; the site's hero entrance, section reveal and button press. `docs/motion-audit.md`, `scripts/check-motion.mjs` and `tools/proof-motion.mjs` came with it. Nothing in the engine, download or conversion paths changed.
- **The evidence commit** `103f1b4` (proof logs and screenshots only).

## The owner's profile and Credential Manager

Nothing on this PC's real profile was written by this build: `%APPDATA%\Plinth` is byte for byte what it was (116 files, no settings files), the two real Credential Manager entries are unchanged (fingerprint, size, write time), the user PATH is unchanged, and the proofs only used throw-away profiles and libraries under `<work>\tmp\`. The install proof's GUI uninstall/reinstall ran in its own folder with a `Plinth/test-010-install` credential prefix, which it deleted again, and its PATH switch returned the user PATH to the exact value and registry type it had.

## What is not covered

- No Authenticode signature; SmartScreen warns.
- The setup is not published; `latest.json` points at a tag and asset that do not exist yet. The repository `Scorp1o117/plinth` is still not created.
- The real self-update from an older installed version was proven earlier on rc.4 → rc.5 (a test release); this final setup was not itself delivered through the updater.
- One PC, zh-CN Windows, one RTX 5070 Ti 16 GB (RTX 50 series) card; the installer's English pages were not driven on an English Windows.
- The two firewall-confirm checks of the monitor proof did not run because this PC already has a firewall rule for the port (covered earlier by the rc3 and dev-build runs).
- The monitor proof's 51, not 53, is that same conditional, not a skipped failure: every check the run reached passed.
