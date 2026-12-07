# Build record: self-update end to end, 0.1.0-rc.4 to 0.1.0-rc.5

Two test builds of one source commit, one published on GitHub, one installed on the owner's PC, and the installed one updating itself from the published one. Followed `docs/release-test-selfupdate.md`. Closes the final review's open point that no installed copy had ever updated itself from GitHub (readiness section "Self-update end to end").

## Source and builds

| | |
|---|---|
| Source commit (both builds) | `aa9bc46bc5a79ecab256af7dd062e31b41e27587` (`origin/main`, also on GitHub). Working tree clean; the build script's version override was restored after each build (`git status` clean, checked) |
| Workspace tests at that commit | 787 passed, 0 failed, 7 ignored (not rerun here) |
| Dry runs | `-Version 0.1.0-rc.4 -TestRelease -DryRun` and the same for rc.5: exit 0, installer names, tags, update address and key check as the page says |
| Toolchain, jobs | `scripts-env.ps1`, `CARGO_BUILD_JOBS=4`, one build at a time; before the builds no cargo, rustc, basalt or python process was running and 16.6 GB RAM was free |
| NSIS and the `-rc.N` version | accepted: no `VIProductVersion` complaint, the setup is named `Plinth_0.1.0-rc.N_x64-setup.exe`, the Windows entry shows `0.1.0-rc.N` |

| | rc.4 (installed only, never published) | rc.5 (published) |
|---|---|---|
| File | `Plinth_0.1.0-rc.4_x64-setup.exe` | `Plinth_0.1.0-rc.5_x64-setup.exe` |
| Size | 15,479,446 bytes | 15,480,382 bytes |
| SHA-256 | `6c0312717cad00023ab097e09409f7fe9d7e54f0544e3cd0ef82ea0330adc09e` | `511a8480cb76d7a5ad67c2492537a1188b3e41f590725b38291ba30e2c16407c` |
| `.sig` | 448 bytes, key id `C2D89A694B2AB48B`, trusted comment names file and version `0.1.0-rc.4` | 448 bytes, same key id, trusted comment names file and version `0.1.0-rc.5` |
| `latest.json` | version `0.1.0-rc.4`, url `.../download/v0.1.0-rc.4/...` | version `0.1.0-rc.5`, url `.../download/v0.1.0-rc.5/...` |
| Build time | 242 s | 194 s |
| `make-latest-json` checks | all PASS (signature verifies, tamper test rejected) | all PASS |

Logs: `docs/evidence/selfupdate/build-0.1.0-rc.4.log`, `build-0.1.0-rc.5.log` (scrubbed). The updater key and password were read from the work folder by the script and never printed or committed. The installers are not committed.

## Release

`gh release create v0.1.0-rc.5 --repo Scorp1o117/plinth --target aa9bc46... --title "0.1.0-rc.5 (test build)" --notes-file release-notes.md --latest` with the rc.5 setup, its `.sig` and `latest.json`.

- URL: <https://github.com/Scorp1o117/plinth/releases/tag/v0.1.0-rc.5>, published 2026-12-07T05:40:32Z. `isPrerelease false`, `isDraft false`, `releases/latest` is `v0.1.0-rc.5`. It is the only release of the repository. rc.4 was not published (`gh release view v0.1.0-rc.4`: not found).
- The notes are the generated bilingual "test build, not the 0.1.0 release" text. The release stays online (owner's decision).
- `https://github.com/Scorp1o117/plinth/releases/latest/download/latest.json` returns rc.5's manifest, byte-identical to the built file. The asset downloaded from the URL inside it has the built SHA-256, and `verify-updater-sig.mjs` gives `true`, `true`, and `true` for the flipped-byte test. Output: `docs/evidence/selfupdate/release-check.txt`.

## What was run on this PC

Windows 11 10.0.26300. The proof is `crates/plinth-desktop/tools/proof-selfupdate.mjs`; it drives the INSTALLED app (per-user folder from the uninstall entry, the real profile in `%APPDATA%\Plinth`, the real Credential Manager prefix `Plinth`) through the WebView2 debug port. The only difference to a normal start is that debug-port setting, which the installer and the relaunched app inherit.

| Step | Result | Evidence |
|---|---|---|
| Install rc.4 through its own setup pages | Windows entry `Plinth`, publisher `SC117`, `0.1.0-rc.4`; app, About and the bundled `plinth --version` say `0.1.0-rc.4` | `baseline.txt` |
| Baseline, before any release existed | the check ends in `Failed. Could not reach the update server, or it sent no update information. (Could not fetch a valid release JSON from the remote)`; 5 of 5 | `baseline.txt`, `screenshots/rc4-baseline-no-release.png` |
| Automatic mode ("download automatically, install on next start") | found rc.5 after 2.4 s, downloaded and kept after 12.6 s from the button press, `pending.bin` is byte for byte the rc.5 setup (SHA-256 above); app quit; second start ran the installer in passive mode; Windows entry `0.1.0-rc.5` 3 s later; rc.5 running 8 s after the quit. **19 of 19** | `update-auto.txt` |
| Notify-only mode ("Update now and restart") from rc.4 installed again | `available` with the English and Chinese test notes, nothing downloaded before the press; after the press the app exited by itself after 9 s, Windows entry `0.1.0-rc.5` after 11 s, rc.5 running after 15 s. **17 of 17** | `update-remind.txt` |
| Log lines (automatic mode), in this order | `Found version 0.1.0-rc.5 (current 0.1.0-rc.4)`; `Downloading 0.1.0-rc.5: https://github.com/Scorp1o117/plinth/releases/download/v0.1.0-rc.5/Plinth_0.1.0-rc.5_x64-setup.exe`; `The update package 0.1.0-rc.5 was downloaded (15480382 bytes) and its signature checks out`; `Installing the update 0.1.0-rc.5 downloaded last time`; `Installing 0.1.0-rc.5: stopping the running model first, then starting the installer` | `update-auto.txt` |
| After the update | app, About, Windows entry and `plinth --version` say `0.1.0-rc.5`; one `Plinth` entry; same install folder; a second check says `Already the latest version`; all 32 values `settings_get` reports are unchanged; `settings.json` and `desktop-ui.json` keep every key; the Credential Manager entries `Plinth/secret/local_management_token` and `Plinth/secret/hf_token` have the same stored-value fingerprint and write time as before (SHA-256 prefix compared, no value printed) | `update-auto.txt`, `update-remind.txt` |
| Chat on rc.5 | Qwen3-0.6B-Q8_0 from a hard-linked copy of the test library (nothing downloaded) started in 2 to 3 s; `/v1/chat/completions` on the app's gateway answered HTTP 200 with text | `update-auto.txt`, `update-remind.txt`, `after.txt` (5 of 5) |
| Refusal (copy of rc.4, own profile and WebView2 folder and Credential Manager prefix) | rc.4's genuine signature on the rc.5 package: refused (`The signature check failed, so this update was discarded and not installed. (The signature verification failed)`); a signature made with another key: refused (`...created with a different key than the one provided`); neither left a package behind. Control with the genuine rc.5 signature over the same route: downloaded, signature checks out, kept. **4 of 4** | `negative.txt`, `screenshots/negative-rejected.png` |

The run was repeated on purpose: the first automatic run (`update-auto-run1.txt`, 15 of 17) failed two checks that were mistakes of the proof script (it looked for the notes in the "downloading" state, where the app does not carry them, and compared settings against the wrong file). The script was fixed and the whole update run again (19 of 19). The first notify run (16 of 17) missed two log lines that the app writes within milliseconds before it exits; the check now asks only for the lines that can be read (see the page's notes).

## Differences and findings

1. **The release build cannot use a local http server.** `The update address must use https.` appears even for 127.0.0.1 (the updater plugin allows http only in debug builds). The negative test therefore uses manifests served over https by `httpbin.org/base64/...` that name the real rc.5 asset. The page `release-test-selfupdate.md` says this now.
2. **Misleading warning after a successful automatic update** (predicted on the page, now seen): the first start of rc.5 logs `An earlier start already tried to install this update without success. It was dropped and will be checked again later` and removes the pending files. Not changed.
3. **Updates card text:** with the default address the address field shows the placeholder `Not set. This build has no update source`, while the build does have the GitHub address (`update_status.endpoint`). The "available" notice reads `New version availableNew version 0.1.0-rc.5` (title and sentence run together). Cosmetic, not changed.
4. The Windows list also holds an old `Plinth 0.3.1` entry (earlier prototype). It was left alone; nothing was uninstalled because no 0.1.x was installed before.
5. GitHub's download counters stayed at 0; the source of the download is shown by the log line with the asset URL and the hash of the kept package.
6. SmartScreen and Authenticode: not seen in the driven runs (the setup is run silently or through its pages by the test tool); the setups are not Authenticode-signed.

## State left on this PC

Plinth `0.1.0-rc.5` is installed and closed. The real profile (`%APPDATA%\Plinth`) now has: language English, the tutorial marked done, update mode automatic, and the library set to a hard-linked copy of the test library under the work folder's `tmp`. The dummy Hugging Face token the proof set was removed from Credential Manager again; the local management token is the app's own and stays. The old `Plinth 0.3.1` entry and its data are untouched.
