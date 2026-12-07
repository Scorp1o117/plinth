# Build record: Plinth 0.1.0 release candidate 3 (final candidate)

One release build of the Windows setup, made from `main` for the final installer proof. Nothing was pushed, published or uploaded, and no GitHub repository was created.

## Source

| | |
|---|---|
| Branch | `Scorp1o117/release-plinth-0-1` (a worktree at `main`) |
| Source commit | `fee3c8ee5416efa49565ca4ac8b52be2aa6eb7d1` ("Merge Basalt 0.7.1 ...") |
| Working tree at build time | clean (`git status` empty). The build regenerates two files under `crates/plinth-desktop/gen/schemas/`; only their line endings differ, and they were restored afterwards |
| Update repository in the build | `PLINTH_REPO=Scorp1o117/plinth` (from `release-config.env`, also set in the environment) |
| Workspace tests at this commit | 715 passed, 0 failed, 6 ignored (run by the owner's task; not rerun for this build) |

The files added after the build (this record, `tools/proof-install-rc3.mjs`, `tools/make-latest-json.mjs`, `tools/make-en-installer-probe.ps1`, evidence under `docs/evidence/rc3/` and `screenshots/`) are not part of the setup.

## Toolchain

| | |
|---|---|
| rustc | 1.100.1 (20ddd0171 2026-11-25) |
| cargo | 1.100.1 (3acc79c0c 2026-11-05) |
| Tauri CLI / `tauri` crate | 2.13.0 / 2.13.0 (CLI from `npm ci` in `crates/plinth-desktop`, lockfile) |
| Node | v24.22.1 |
| MSVC / Windows SDK | 14.44.35207 / 10.0.28000.0 (project-local, `scripts-env.ps1`) |
| NSIS | 3.13 (the copy Tauri keeps in `%LOCALAPPDATA%\tauri`) |
| Installer | NSIS through `tauri build`, per-user, languages English and zh-CN chosen by the Windows display language |

## Commands

```powershell
. .\crates\plinth-desktop\scripts-env.ps1            # CARGO_BUILD_JOBS=4
$env:PLINTH_MAX_NEW_BYTES = '5000000000'
$env:PLINTH_REPO = 'Scorp1o117/plinth'
$env:TAURI_SIGNING_PRIVATE_KEY = <content of plinth-updater.key>
$env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = <password>  # both read from D:\Workspace\plinth\secrets, never printed or committed
cd crates\plinth-desktop; .\node_modules\.bin\tauri.cmd build --bundles nsis
```

Free RAM before the build: 18.1 GB. No cargo, rustc, basalt or conversion process was running (checked before the build and before each proof).
The worktree had no `target/` folder, so this was a cold build.

**Time taken:** 4 min 16 s in all (255.7 s, 02:40:12 to 02:44:27 UTC on 2026-12-07); `cargo` release profile 4 min 06 s, the rest was bundling and signing.

## Artifact

| | |
|---|---|
| File | `D:\Workspace\plinth\haddock\target\release\bundle\nsis\Plinth_0.1.0_x64-setup.exe` |
| Size | 10,410,808 bytes (9.93 MiB) |
| SHA-256 | `b447a0fb34bd5a392597f2fb9cf0d6c4f95f34c4903546f9fd053fb7d62fa4df` |
| Updater signature | `Plinth_0.1.0_x64-setup.exe.sig`, 436 bytes, next to the setup; a copy is in `docs/evidence/rc3/` (a signature is public) |
| Built (UTC) | 2026-12-07 02:44 |
| Installed program | `plinth-desktop.exe`, 36,679,680 bytes |
| Authenticode | `NotSigned` (`Get-AuthenticodeSignature`). SmartScreen will warn; the release notes say so |
| Manifest | `target\release\bundle\nsis\latest.json` (copy: `docs/evidence/rc3/latest.json`) |

The rc2 setup (SHA-256 `07b0092f...c190a8`, 10,182,408 bytes) is replaced by this one. The setup binary is not committed.

## Updater signature and `latest.json`

`node crates/plinth-desktop/tools/make-latest-json.mjs <setup> <latest.json> --notes "..."` writes the manifest for
`https://github.com/Scorp1o117/plinth/releases/latest/download/latest.json`:

- `version` `0.1.0`, `pub_date` `2026-12-07T03:02:34Z`
- `platforms.windows-x86_64.signature`: the content of the `.sig`, byte for byte
- `platforms.windows-x86_64.url`: `https://github.com/Scorp1o117/plinth/releases/download/v0.1.0/Plinth_0.1.0_x64-setup.exe` (the asset of tag `v0.1.0`)

The same script then takes the signature out of `latest.json` and checks it with `verify-updater-sig.mjs` against the public key in `tauri.conf.json`
(`docs/evidence/rc3/latest-json-check.txt`): key id `C2D89A694B2AB48B` on both sides, file signature true, trusted-comment signature true
(file `Plinth_0.1.0_x64-setup.exe`, version `0.1.0`), one flipped byte is rejected. 8 of 8 checks. The release must carry the asset under the exact
file name above and the tag `v0.1.0`, and `latest.json` must be uploaded as an asset of the same release.

## Proofs on the installed build

All run on `plinth-desktop.exe` installed by the setup's own GUI into `D:\Workspace\plinth\tmp\install-rc3\app`, with throw-away profiles and a throw-away Credential Manager prefix (`PLINTH_CRED_TARGET`), so the owner's own profile and credential entries were not used. Nothing was downloaded; `D:\Workspace\plinth\models` was not touched.

| Proof | Result | Output |
|---|---|---|
| `tools/proof-install-rc3.mjs` (GUI install, full tutorial, chat, language, engine card, token, GUI uninstall, GUI reinstall) | **45 of 45** | `screenshots/install-rc3/` (`install-rc3-proof.txt`, 32 pictures) |
| `tools/proof-token.mjs` | **25 of 25** | `docs/evidence/rc3/proof-token.txt`, `screenshots/rc3/token/` |
| `tools/proof-monitor.mjs` (Qwen3-0.6B) | **53 of 53** | `docs/evidence/rc3/proof-monitor.txt`, `screenshots/rc3/monitor/` |
| `tools/proof-hubfeatures.mjs` | **90 of 90** | `docs/evidence/rc3/proof-hubfeatures.txt`, `screenshots/rc3/hubfeatures/` |

The monitor and hub-feature proofs write into their old screenshot folders; the new pictures were copied to `screenshots/rc3/` and the rc2-era pictures were restored, so the old evidence is unchanged.

The first run of `proof-install-rc3.mjs` stopped with 44 of 45: my check of the English card text used the wording of a unit test ("45 GB", "10 minutes", "never does that by itself") instead of the card's own text ("45.2 GB", "about 10 min", "never starts that by itself"), and the final clean-up crashed on a credential entry that was not there. Both were mistakes in the proof script, fixed, and the whole proof was run again from a clean start (45 of 45). The app behaved the same in both runs.

### Engine card: Basalt 0.7.1, "needs conversion (requantize)"

Phase 4 of the install proof opens Settings on the installed app, with a throw-away library whose `engines/` and `derived/` are directory junctions to `engines-test-library-prep` (Basalt v0.6.2 and its prepared pack `pack-cec7060d4cd7baea`; the library root itself, the profile and the cache are new). It presses "Check for updates" against real GitHub (read-only) and only looks:

- Basalt row: `Installed v0.6.2 (cuda13) · Latest v0.7.1`, checksum `pinned in Plinth`, status `needs_conversion_requant`, about 10 min and 45.2 GB at the peak (a side file of about 7 GB included), "Plinth never starts that by itself: until you convert, your model keeps using the old build." In Chinese the same state is worded in Chinese. Pictures `rc3-15-engine-card-en.png`, `rc3-16-engine-card-zh.png`.
- Backend answer: `latest_version v0.7.1`, `derived.status needs_conversion_requant`, `what pack`, `conversion_minutes 10`, `conversion_bytes 45,200,000,000`.
- No update and no conversion was started: the update status is not busy, the file list, sizes and times of `engines/` and `derived/` are identical before and after, and no python, basalt or converter process appeared.
- On this PC's network the other three rows said the checksum is "given only by a download mirror", so llama.cpp, Strata and PolyStrata showed no update button. That is the existing trust rule at work (GitHub's own API did not answer with a checksum on this connection), not a defect of the build.

### Uninstall and reinstall

Phase 5: a throw-away Hugging Face token is saved (Credential Manager entry `Plinth/test-rc3-install/secret/hf_token`), the uninstaller is driven through its GUI, then the setup is driven again over the same folder.
After the uninstall: program files, both shortcuts and the Windows entry are gone; `settings.json`, the model library and the original model file stay; the Credential Manager entry stays (the uninstall page says the program only is removed).
After the reinstall: program, shortcuts and Windows entry are back; the language, library folder and "tutorial done" are as before; `token_set` is still true; the first-run tutorial does not open again; the library still lists the model. The throw-away credential entries were deleted at the end.

### English installer pages

The setup contains both languages and NSIS picks one at start from the Windows display language (`displayLanguageSelector` is false; English is the first language and the fallback for every language other than zh-CN). That choice was not run on an English Windows: this PC's display language is Chinese, which cannot be changed without signing out. As a probe, `tools/make-en-installer-probe.ps1` builds a copy of the same setup script with the Chinese language removed (not shipped, from the files `tauri build` left in `target`) and the GUI driver ran it: welcome, install folder, install, finish, then the uninstaller (confirm, finish), all in English; `screenshots/install-rc3-en/`. The installer therefore has English pages and shows them wherever Windows is not Chinese. See "Limits" for what is not shown.

## CLI

The setup installs `plinth-desktop.exe`, the uninstaller and `licenses\` only; **the installer does not contain `plinth.exe`** (`docs/evidence/rc3/installed-folder-listing.txt`). The CLI is a separate binary of the `plinth-cli` crate. I built it from the same commit (`cargo build --release -p plinth-cli`, 1 min 14 s, `target\release\plinth.exe`, 18,053,120 bytes) and ran it with the installed folder as the working directory and a throw-away data dir:

- `plinth --help`: exit 0 (`docs/evidence/rc3/cli-help.txt`)
- `plinth hw --json`: exit 0, CPU AMD Ryzen 7 9800X3D, NVIDIA GeForce RTX 5070 Ti, driver 621.40 (`cli-hw.json`)
- `plinth status --json` with nothing running: exit 3 ("nothing answers at that address", the documented code), `{"running": false, "schema": 1, "url": "http://127.0.0.1:17870", ...}` (`cli-status.json`)

## Limits

- Not run: app self-update end to end (an installed older version updating from GitHub). It needs the published repository and a test release.
- The English installer pages were shown through the probe copy, not through the Windows-language choice on an English PC.
- The CLI is not part of the installer; it was run from `target\release`, not from the installed folder.
- No second PC, no SmartScreen test on a downloaded copy, no Authenticode signature.
- Another worker's `plinth engine prepare --engine basalt` (from the `pearlfish` worktree) started at 11:00 local time, after the four proofs ended and while the CLI commands were run. It was not touched. The CLI outputs do not depend on it.
