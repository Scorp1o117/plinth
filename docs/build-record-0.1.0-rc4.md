# Build record: Plinth 0.1.0 release candidate 4 (plinth.exe in the installer)

Four release builds of the Windows setup from branch `Scorp1o117/bundle-cli`. The first was thrown away after the install proof found a bug in the new PATH switch. The second was superseded when `origin/main` gained `6d602bf` (Basalt MTP drafter), and the third when the CLI defaults below were added (task: "two CLI defaults, then one RC4 build"). The fourth is the candidate. Nothing was pushed, published or uploaded.

## What changed against rc3

- **`plinth.exe` is in the setup**, installed next to `plinth-desktop.exe` in the per-user folder. Mechanism: a Tauri `resources` overlay, `crates/plinth-desktop/tauri.release.json`, passed with `tauri build --config`. It maps `target/cli-stage/plinth.exe` to `plinth.exe`. `externalBin` was rejected because `tauri-build` would then demand the file for every cargo build and test. The updater and its signature are unaffected (the installer is still one NSIS setup with one `.sig`).
- `scripts/release-build.ps1` fixes the build order so both programs come from the same commit: `cargo build --release -p plinth-cli`, copy to `target\cli-stage\plinth.exe`, `tauri build --bundles nsis --config tauri.release.json`, then `make-latest-json.mjs`.
- **Settings, "Command line" card:** where `plinth.exe` is, a copy button, and the switch "Add plinth to my PATH" (user PATH only, `HKCU\Environment`, off by default, `WM_SETTINGCHANGE` broadcast, registry type kept). Plinth records an entry it added in `HKCU\Software\SC117\Plinth\CliPathEntry`. The uninstaller runs `plinth-desktop.exe --remove-cli-path` (not on an update) and takes the entry out again. English and Chinese.
- **CLI defaults (added after the MTP rebase):** with no `--library` and no `PLINTH_LIBRARY`, library commands use the library the app uses (`active_library` in the shared `settings.json`, the same one the app writes), and `--json` results and the `ready` event carry `library_used: {path, source: flag|env|settings}`; when the app has not picked a library the command fails with a usage error (exit 64) naming `active_library` and the file, and never creates a folder. `plinth run`, `serve`, `gateway` and `net` default to the app's saved gateway port on 127.0.0.1 (`plinth status`, `stop` and `bench run` already did). `--library`, the environment, `--listen`, `--port` and `--url` still win. A saved LAN bind (remote access) is deliberately not taken over: opening the gateway beyond this PC needs an explicit `--listen` and an access key. `plinth gateway` still keeps its history in memory when no `--library` is given. Tests: `with_no_flags_the_cli_uses_the_apps_library_and_says_which`, `serve_with_no_flags_listens_on_the_apps_port_and_uses_its_library`, `the_cli_defaults_follow_the_saved_library_and_bind`, and unit tests in `defaults.rs`; the CLI tests no longer read the real profile (`PLINTH_DATA_DIR` points at an empty folder).`n- **One installation:** the CLI and the app read the same `%APPDATA%\Plinth\settings.json` (`PLINTH_DATA_DIR` moves both). `plinth status`, `stop` and `bench run` follow the `gateway_port` of that file, so `plinth status` sees the desktop app's gateway. `plinth stop` (without `--model-only`) on the app's gateway is refused with a hint, and `plinth stop --model-only` unloads the app's model; the CLI never closes the app.
- Proof tooling now scrubs what it writes: `tools/scrub.mjs` and `tools/clean-logs.mjs` (see "Scrubbing").

## Source

| | |
|---|---|
| Branch | `Scorp1o117/bundle-cli`, from `origin/main` at `cfcf8f9` |
| Source commit of the candidate build | `a249c46` (the branch rebased onto `origin/main` `6d602bf`, plus the CLI defaults). Rebased commits: `c622d9a`, `c27457e`, `2dfb913`, `856af5a`; they are the earlier local `2bcb4bf`, `c8cb1a8` and evidence commits replayed on `6d602bf` (nothing pushed) |
| Working tree at build time | clean. The build rewrites two files under `crates/plinth-desktop/gen/schemas/` (line endings only); the script restores them |
| Workspace tests at this source (debug) | 736 passed, 0 failed, 6 ignored (`cargo test --workspace --no-fail-fast`). Before the CLI defaults: 730 passed and 1 failed in the first run, the timing test `idle_unload_stops_only_what_auto_load_started` (`plinth-engines`), which passed 3 of 3 when rerun alone and passed in this run |
| `check-i18n`, `check-stops` | ok (1868 keys), ok |

## Toolchain

Unchanged from rc3: rustc/cargo 1.100.1, Tauri CLI and crate 2.13.0, Node v24.22.1, MSVC 14.44.35207, Windows SDK 10.0.28000.0, NSIS 3.13, `CARGO_BUILD_JOBS=4`, `PLINTH_MAX_NEW_BYTES=5000000000`, updater key and password read from `<work>\secrets` by the script and never printed or committed.

## Builds

Free RAM before each build was 17.1 to 17.7 GB, and no cargo, rustc, basalt or python process of another workspace was running (checked with `tmp/preflight.ps1` before each build and before each GUI proof; one other workspace's `cargo test -p plinth-engines` was running earlier and I waited until it ended, and the Basalt worker finished before the rebase). The `target/` folder already held earlier builds, so these were warm builds.

| | Source | Time | Result |
|---|---|---|---|
| Build 1 (discarded) | `2bcb4bf` | 202 s (CLI 52 s, desktop 2 min 16 s) | 15,284,755 bytes, SHA-256 `722892e5...103604`. The proof found that the PATH switch could not turn on: `ui/js/api.js` sent `{ req: { on } }` while its `call` helper already wraps the arguments in `req`, so the command got no `on` field (`invalid args req for command cli_set_path: missing field on`). all 5 failing checks of that run came from this one bug (the switch, the record, the shell lookup, switching on again, and the update step that depends on it) |
| Build 2 (superseded) | `a20dc46` (same changes before the rebase) | 120 s | 15,282,895 bytes, SHA-256 `9e56c8e0...447d`. Passed the install proof 61 of 61 and `proof-token` 25 of 25; replaced because it did not contain `6d602bf` |
| Build 3 (superseded) | `2dfb913` | 198 s | 15,332,533 bytes, SHA-256 `c1af512b...bd4e`. Contained the MTP drafter, not the CLI defaults. Install proof 61 of 61, `proof-token` 25 of 25 |
| Build 4 (candidate) | `a249c46` | 189 s (`plinth-cli` and the desktop crate recompiled) | below |

## Artifact

| | |
|---|---|
| File | `target\release\bundle\nsis\Plinth_0.1.0_x64-setup.exe` |
| Size | **15,324,569 bytes** (14.61 MiB); rc3: 10,410,808 (+4,913,761: `plinth.exe` and the MTP drafter code) |
| SHA-256 | **`dc06efb41930e7d8bc5249cc13938ec1f9a2e79e8fdcb38ede4323e187bcee6a`** |
| Updater signature | `Plinth_0.1.0_x64-setup.exe.sig`, 436 bytes (copy in `docs/evidence/rc4/`), key id `C2D89A694B2AB48B` |
| Installed files | `plinth-desktop.exe` 36,785,152 bytes, `plinth.exe` 18,136,576 bytes (identical to `target\release\plinth.exe`, same hash), `uninstall.exe`, `licenses\` (`docs/evidence/rc4/installed-folder-listing.txt`) |
| Authenticode | not signed; SmartScreen will warn, as before |
| Manifest | `target\release\bundle\nsis\latest.json`, `pub_date` 2026-12-07T04:19:07Z (copy: `docs/evidence/rc4/latest.json`) |

`latest.json` was regenerated by `tools/make-latest-json.mjs` and checked: 8 of 8, signature verifies against the public key in `tauri.conf.json`, trusted comment names this file and version 0.1.0, a flipped byte is rejected (`docs/evidence/rc4/latest-json-check.txt`). URL: the asset of tag `v0.1.0` of `Scorp1o117/plinth`. The rc3 setup (`b447a0fb...`) is replaced by this one.

## Proofs on the installed build

Run on the setup installed through its own GUI into a throw-away folder, with throw-away profiles and a throw-away Credential Manager prefix; no download, `models` not touched.

| Proof | Result | Output |
|---|---|---|
| `tools/proof-install-rc4.mjs` | **62 of 62** (earlier builds: 61 of 61 on build 3, 56 of 61 on build 1) | `screenshots/install-rc4/install-rc4-proof.txt`, pictures there |
| `tools/proof-token.mjs` | **25 of 25** | `docs/evidence/rc4/proof-token.txt`, `screenshots/rc4/token/` |

`proof-install-rc4.mjs` is the rc3 walk (setup GUI, tutorial, chat in the app and through 127.0.0.1:17870, language, token, GUI uninstall, GUI reinstall) plus the new checks. The engine-card phase of rc3 is not rerun: the engine card code did not change, and the Basalt folders belong to another worker. The monitor and hub-feature proofs were not rerun (nothing they cover changed).

New checks, all passed:

- `plinth.exe` is in the installed folder (18,136,576 bytes).
- Run from the installed folder, with the app's data folder and no `--url`: `--help` exit 0 (`cli-help.txt`); `hw --json` exit 0 (`cli-hw.json`).
- **App running, model up:** `status --json` exit 0, `running: true`, `url` `http://127.0.0.1:17870`, model `ready`, and `pid` is the `plinth-desktop` process (`cli-status-running.json`). `stop --json` is refused with exit 1 and the `--model-only` hint, the app and its model keep running (`cli-stop-refused.txt`). `plinth serve --listen 127.0.0.1:17870` cannot start (OS error 10048, address taken) and does not disturb the app (`cli-serve-port-taken.txt`). `models list --json --library <the app's library>` lists the app's model. `stop --model-only --json` exit 0, the app's model is `stopped`, and `status` then still shows the gateway with no model (`cli-stop-model-only.json`).
- **No flags (the CLI defaults):** `models list --json` with no `--library` lists the app's model; `autoload show --json` answers `library_used: {path: <the app's library>, source: "settings"}` (`cli-library-used.json`); `serve --json` with no `--library` and no `--listen` tries `127.0.0.1:17870`, the app's own address, and cannot take it while the app runs (OS error 10048), without disturbing the app (`cli-serve-port-taken.txt`).`n- **App closed:** `status --json` exit 3, `running: false` (`cli-status-stopped.json`).
- **PATH switch**, driven through the Settings card of the installed app: off after a fresh install (PATH unchanged, no record); on adds the install folder to the user PATH only (13 to 14 entries, registry type kept), writes the record, and a new shell finds `plinth.exe` by name; off restores the PATH byte for byte (value and type) and removes the record; on again; a silent `setup /S /UPDATE` over the install keeps the entry and the record; the GUI uninstall takes the entry out (PATH identical to the snapshot taken before the proof) and removes the record; the reinstall leaves PATH alone. The proof restores the original PATH in any case.
- Uninstall and reinstall keep the settings, the library and the credential entry, as in rc3.

The user PATH on this PC is a plain string (`REG_SZ`), so the `REG_EXPAND_SZ` case is covered by the unit tests of the path edit (`real::cli`, which keep `%VAR%` text and type), not by the installed proof.

## Scrubbing

Logs the proofs write now pass through `scrub()` (`tools/scrub.mjs`: private IPv4 and IPv6 ranges (LAN and tailnet) become `x.x` placeholders, user-profile paths, the workspace folder as `<work>`, `<workspace>`, `<D>` and `<host>` placeholders). `tools/clean-logs.mjs` is imported by `drive.mjs` and wraps stdout, stderr and the `.txt/.md/.log` files a proof writes; `proof-install-rc4.mjs` scrubs the CLI outputs it saves and the installer GUI logs. `node tools/scrub.mjs --check` finds nothing in the committed rc4 evidence. Pictures cannot be scrubbed afterwards: the proof hides paths and addresses in the page text before each shot, the installer's own GUI pictures (they show the install folder) are not committed, and two tutorial pictures that showed the typed model folder in an input field (`rc4-04`, `rc4-05`) were left out. The proof script hides that field in pictures since `c27457e`/`2dfb913`; I removed these two pictures anyway rather than review them.

Later: `tools/make-latest-json.mjs` and `tools/verify-updater-sig.mjs` import `clean-logs.mjs` too, so the latest.json check prints no user or temp folder (the Windows temp folder is now `<temp>`; the earlier `docs/evidence/rc4/latest-json-check.txt` still showed the temp folder under the user profile and was rewritten to `<temp>\latest-check.json`, and the drive mount in `docs/evidence/rc3/cli-hw.json` became `<D>\`). `node tools/check-evidence.mjs` runs the same rules over every tracked text file under `docs/`, the proof screenshot folders, the READMEs, `SECURITY.md` and `skills/`, and fails on any LAN or tailnet address, user-name path, workspace path, folder on the D drive or the PC's name; only the documented example folder `D:\Plinth` is allowed. It reports 79 files clean.

After this run, the paths in `proof-install-rc4.mjs` and `proof-install-rc3.mjs` changed: they read `PLINTH_WORK` through `tools/workdir.mjs` instead of a fixed `D:` folder, and stop with a message when the test model or engine folder is missing. `scripts/release-build.ps1` reads the updater key from `<work>\secrets` the same way. None of this is in the installer, so the SHA-256 above is unchanged and the proofs were not rerun.

## Limits

- Not run: app self-update end to end (older installed version updating from GitHub). It needs the published repository and a test release. The silent `/UPDATE` over the install was run and keeps the PATH entry.
- English installer pages on an English Windows, SmartScreen, Authenticode and a second PC: not tested (as in rc3).
