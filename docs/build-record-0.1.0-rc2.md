# Build record: Plinth 0.1.0 release candidate 2

One release build of the Windows setup, made for the rc2 installer proof. Nothing was published.

## Source

| | |
|---|---|
| Branch | `Scorp1o117/plinth-ui-mockups` |
| Source commit | `6a600861b1f2aef90c02567504a59f706d9d148d` ("docs: release readiness for rc2 ...") |
| Working tree at build time | clean (`git status` empty) |
| Contains | `main` at `cea719b` (all P1 and P2 review fixes), the top-50 snapshot commit `114e7b4`, desktop engine updates `efaaeb8` |

The proof scripts and screenshots committed after the build (`drive-nsis.ps1`, `proof-install-rc2.mjs`, `verify-updater-sig.mjs`, `screenshots/install-rc2/`, this record) do not change any file that is in the setup.

## Toolchain

| | |
|---|---|
| rustc | 1.100.1 (20ddd0171 2026-11-25) |
| cargo | 1.100.1 (3acc79c0c 2026-11-05) |
| Tauri CLI / `tauri` crate | 2.13.0 / 2.13.0 |
| Node | v24.22.1 |
| MSVC / Windows SDK | 14.44.35207 / 10.0.28000.0 (project-local, `scripts-env.ps1`) |
| Installer | NSIS through `tauri build` (per-user, zh-CN and English) |

## Commands

```powershell
. .\crates\plinth-desktop\scripts-env.ps1            # CARGO_BUILD_JOBS=4
$env:PLINTH_MAX_NEW_BYTES = '5000000000'
cargo test --workspace                                # once, before the build: 592 passed, 0 failed
$env:TAURI_SIGNING_PRIVATE_KEY = <content of plinth-updater.key>
$env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = <password>  # both from <workspace>\secrets, never committed
cd crates\plinth-desktop; npx tauri build --bundles nsis
```

Free RAM before the test run and the build: 15.3 GB. No other cargo process was running. The release build took 1 min 55 s (2 min 06 s with bundling).

## Artifact

| | |
|---|---|
| File | `target\release\bundle\nsis\Plinth_0.1.0_x64-setup.exe` |
| Size | 10,182,408 bytes (9.71 MiB) |
| SHA-256 | `07b0092f0037b150fd0e8b8998cdbdabdd7e3ac302d705234ed7fc0545c190a8` |
| Updater signature | `Plinth_0.1.0_x64-setup.exe.sig`, 436 bytes |
| Built (UTC) | 2026-12-06 21:39 |
| Installed program | `plinth-desktop.exe`, 35,635,200 bytes |
| Authenticode | `NotSigned` (`Get-AuthenticodeSignature`). SmartScreen will warn; the release notes say so |

The previous setup (before the review fixes) had SHA-256 `b65dbab4edd813f91e0c69e873e70710618f077359a607d449f41b3f5fe37e25` and 9,788,293 bytes. It is replaced by this one.

## Updater signature, checked against the committed public key

`node crates/plinth-desktop/tools/verify-updater-sig.mjs target/release/bundle/nsis/Plinth_0.1.0_x64-setup.exe` reads the public key from `crates/plinth-desktop/tauri.conf.json` (`plugins.updater.pubkey`) and the `.sig` file, and checks both signatures of the minisign format (BLAKE2b-512 pre-hash, Ed25519):

```
public key id (tauri.conf.json): C2D89A694B2AB48B
signature key id:                C2D89A694B2AB48B
trusted comment: timestamp:1796593160	file:Plinth_0.1.0_x64-setup.exe	version:0.1.0
file signature verifies:          true
trusted comment signature verifies: true
one flipped byte is rejected:     true
```

## Installer proof

`node crates/plinth-desktop/tools/proof-install-rc2.mjs`, output `crates/plinth-desktop/screenshots/install-rc2/install-rc2-proof.txt`, **29 of 29** checks, screenshots in the same folder. All paths are under `<workspace>\tmp\install-rc2` (install folder, profile, library). Only `<workspace>\metrics-test-library` is read (the Qwen3-0.6B file and a llama.cpp build are hard-linked from it). `<workspace>\models` and the prototype folder were not touched.

1. **Setup GUI driven.** `tools/drive-nsis.ps1` finds the installer window with UI Automation, saves a picture of each page (`install-gui-01` to `05`) and presses the page buttons: welcome, install folder, install (progress), finish. On the finish page it clears "run Plinth" (so the app does not start on the owner's real profile) and leaves "create a desktop shortcut" on. The NSIS controls are plain Win32 buttons without an Invoke pattern, so pressing uses `WM_COMMAND(IDOK)` to the setup window. Result: files, per-user Windows entry (Plinth 0.1.0, SC117), Start menu and desktop shortcuts as expected. The log of pages is `install-gui-log.txt`.
2. **Installed app, empty profile, empty library.** The first-run tutorial opens by itself. The library is switched to an empty test folder first (the tutorial's drive list would create `D:\Plinth`, which this proof does not use). Hardware check; the Qwen3-0.6B Q8_0 file on disk (639,446,688 bytes) is imported from its folder with "I already have model files". The library file is a hard link of the file on disk (same file id, no new bytes, nothing downloaded). Location, prepare and start link the llama.cpp build already on disk (b12971, found with `PLINTH_ENGINE_SCAN`); the model runs. A chat in the tutorial is answered. A request to `http://127.0.0.1:17870/v1/chat/completions` returns HTTP 200 and `/v1/models` lists the model. The tutorial ends and does not come back.
3. **Language.** Switching to English in Settings changes the whole window at once, with no restart.
4. **Uninstaller GUI driven** (`uninstall-gui-01`, `02`): confirm page and finish page. The program files, both shortcuts and the Windows entry are gone. The profile (settings) and the model library stay, and the original model file on disk is untouched.

What this proof does not show: the engine download path (a real llama.cpp download from GitHub was not run, by instruction), a download of the model from Hugging Face (the model was imported), a repeat on a second PC, and SmartScreen behaviour on a downloaded copy.

## Notes for the owner

- While the workspace test run and the desktop proofs ran, Windows showed its firewall prompt ("allow public and private networks to reach this app") for test programs (`autoload-<hash>.exe`, the debug `plinth-desktop.exe`). They are test binaries in `target\debug`, not the installed app. They were answered with Cancel or left open; no allow rule was added by the proofs. Pending prompts can be closed or denied from the Windows Security notification area.
- The proof uses the machine's real UI language (Chinese). The installed setup's pages are therefore in zh-CN; the English pages were not driven.
