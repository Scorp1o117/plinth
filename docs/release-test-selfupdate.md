# Test release: does the installed app update itself from one GitHub Release to the next?

Status: run once on the owner's PC on 2026-12-07 (rc.4 installed, rc.5 published, rc.4 updated itself twice, in both update modes). Result and numbers: [build-record-0.1.0-rc.4-rc.5-selfupdate.md](build-record-0.1.0-rc.4-rc.5-selfupdate.md); evidence in `docs/evidence/selfupdate/`; the proof script is `crates/plinth-desktop/tools/proof-selfupdate.mjs`. The steps below are the plan; the notes at the end of this page list what differed.

## What this proves

Install **0.1.0-rc.4**. Publish **0.1.0-rc.5** as a normal (not pre-release) GitHub Release marked as a test build. Watch rc.4 find rc.5, download it, check the signature, install it and restart as rc.5. Both builds come from the same source commit; only the version differs. The real 0.1.0 is not published and is not touched by any of this.

It proves the chain `latest.json` on GitHub -> signature check against the key in `tauri.conf.json` -> installer -> new version. It does not prove anything about the 0.1.0 content.

Why "normal, not pre-release": the app asks `https://github.com/Scorp1o117/plinth/releases/latest/download/latest.json`. GitHub's `latest` alias skips pre-releases and drafts, so a pre-release would not be found. The semver pre-release part in the *version* (`-rc.5`) is a different thing and is fine: the updater orders `0.1.0-rc.4 < 0.1.0-rc.5 < 0.1.0`.

## What the build script does with `-Version`

`scripts\release-build.ps1 -Version 0.1.0-rc.5 -TestRelease` puts the version into the three files that carry it, builds, and puts the original bytes back (in a `finally`, so also after an error or Ctrl+C):

| File | What changes | Why |
|---|---|---|
| `Cargo.toml` | `[workspace.package] version` | plinth-desktop, plinth-cli and the other crates inherit it (`CARGO_PKG_VERSION`: log line, settings, user agents) |
| `Cargo.lock` | the six `plinth-*` entries | otherwise cargo rewrites the lock file during the build |
| `crates/plinth-desktop/tauri.conf.json` | `version` | the app's own version (`package_info`, which the updater compares), the setup name `Plinth_<version>_x64-setup.exe`, the version in the signed trusted comment, the Windows uninstall entry |

It refuses to start when one of the three has uncommitted changes (it would have nothing correct to restore). `tools\make-latest-json.mjs` then gets `--version`, and checks that the version, the installer file name and the signature file agree. The public-key check is unchanged.

`-TestRelease` (needs `-Version` with a `-rc.N` part) writes a bilingual "test build, not the 0.1.0 release" text into the `latest.json` notes (what the app shows as the update notes) and into `target\release\bundle\nsis\release-notes.md` (the GitHub release text). The texts are in `scripts\test-release\`.

Versions are plain semver: `0.1.0-rc.5` yes; `v0.1.0-rc.5`, `0.1`, `0.1.0+build`, `01.0.0`, numbers above 65535 no.

## Before you start

1. Check out the commit you want both builds to come from. Use the same commit for rc.4 and rc.5. Write it down: `git rev-parse HEAD`.
2. `Cargo.toml`, `Cargo.lock` and `crates\plinth-desktop\tauri.conf.json` must have no uncommitted changes: `git status --short -- Cargo.toml Cargo.lock crates/plinth-desktop/tauri.conf.json` prints nothing. Other uncommitted files only give the usual warning.
3. The updater key and its password are in `<work>\secrets` (`plinth-updater.key`, `plinth-updater.key.password.txt`), the key whose public half is in `tauri.conf.json`. `<work>` is `PLINTH_WORK`, or the folder that holds the checkout.
4. For `gh`: logged in (`gh auth status`) with write access to `Scorp1o117/plinth`, and the repository is public (the app downloads `latest.json` without signing in).
5. The commit you build from must exist on GitHub if you pass `--target <sha>` below (push it, or create the tag yourself first). `gh` cannot tag a commit GitHub does not have.
6. No other release build is running (they share `target\`).

## 1. Dry runs

They print every file that would change and the final values, and change nothing:

```powershell
pwsh scripts\release-build.ps1 -DryRun -Version 0.1.0-rc.4 -TestRelease
pwsh scripts\release-build.ps1 -DryRun -Version 0.1.0-rc.5 -TestRelease
```

Read the output. The installer must be `Plinth_0.1.0-rc.4_x64-setup.exe` (then `...rc.5...`), the tag `v0.1.0-rc.N`, the update address `https://github.com/Scorp1o117/plinth/releases/latest/download/latest.json`, and "updater key and password ... found". It exits 1 with the reason if the real run would refuse to start.

## 2. Build rc.4 and rc.5, one after the other

Each build is a full release build (the version is compiled in, so the plinth crates recompile every time; the dependencies stay cached). Copy the outputs out of `target\` after each build, because the next build replaces `latest.json` and `release-notes.md` (the installers keep their own names).

```powershell
$work = if ($env:PLINTH_WORK) { $env:PLINTH_WORK } else { (Resolve-Path ..).Path }
foreach ($v in '0.1.0-rc.4', '0.1.0-rc.5') {
  pwsh scripts\release-build.ps1 -Version $v -TestRelease
  if ($LASTEXITCODE) { throw "build $v failed" }
  $out = Join-Path $work "test-release\$v"
  New-Item -ItemType Directory -Force $out | Out-Null
  $nsis = 'target\release\bundle\nsis'
  Copy-Item "$nsis\Plinth_${v}_x64-setup.exe", "$nsis\Plinth_${v}_x64-setup.exe.sig", "$nsis\latest.json", "$nsis\release-notes.md" $out
  git status --short -- Cargo.toml Cargo.lock crates/plinth-desktop/tauri.conf.json   # must print nothing
}
```

Each build ends with the line `Plinth_<v>_x64-setup.exe  <bytes>  SHA-256 <hash>  (<s> s)` and `version files restored`. Keep both lines. The `-rc.4` folder needs only the installer; the other files in it are for the record. **Do not publish rc.4 anywhere.** It is only installed on the machine.

If the build stops at the installer step with a complaint about the version (`VIProductVersion` or similar), stop and report the message. NSIS writes a numeric file version into the setup and the Tauri bundler decides how a `-rc.N` part is handled; this has not been tried in this repository yet. Do not edit the installer template to get past it without asking.

## 3. Install rc.4 and look at it before anything is published

1. Run `Plinth_0.1.0-rc.4_x64-setup.exe` from `<work>\test-release\0.1.0-rc.4`.
2. Check: Windows lists Plinth with version `0.1.0-rc.4`:
   ```powershell
   Get-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Plinth | Select-Object DisplayName, Publisher, DisplayVersion
   ```
   In the app, Help -> About Plinth shows `0.1.0-rc.4`, and Settings -> Updates shows the current version `0.1.0-rc.4` and the update address above.
3. Set the update mode you want to test first (Settings -> Updates -> Update mode): "Download automatically, install on next start" (the default) or "Notify only". The test below describes both.
4. Press "Check for updates" now. No release exists yet, so the expected answer is an error that the update server cannot be reached (most likely a 404 from GitHub). Record what it says. This is the baseline: the later success comes from the release, not from something else.

## 4. Publish rc.5 (and only rc.5)

From `<work>\test-release\0.1.0-rc.5`:

```powershell
cd "$work\test-release\0.1.0-rc.5"
gh release create v0.1.0-rc.5 --repo Scorp1o117/plinth --target <commit sha> `
  --title "0.1.0-rc.5 (test build)" --notes-file release-notes.md --latest `
  Plinth_0.1.0-rc.5_x64-setup.exe Plinth_0.1.0-rc.5_x64-setup.exe.sig latest.json
```

Do not add `--prerelease` or `--draft`. Leave the notes file as generated; it says in English and Chinese that this is a test build.

The updater needs exactly these asset names:

| Asset | Needed by the app | Why |
|---|---|---|
| `latest.json` | yes, exact name | the app asks `.../releases/latest/download/latest.json` |
| `Plinth_0.1.0-rc.5_x64-setup.exe` | yes, exact name | `latest.json` points at `.../releases/download/v0.1.0-rc.5/Plinth_0.1.0-rc.5_x64-setup.exe` |
| `Plinth_0.1.0-rc.5_x64-setup.exe.sig` | no | the signature is inside `latest.json`; upload it for the record |

Check the release from outside before you test the app:

```powershell
gh release view v0.1.0-rc.5 --repo Scorp1o117/plinth --json tagName,isPrerelease,isDraft,assets --jq '{tagName,isPrerelease,isDraft,assets:[.assets[].name]}'
$t = Join-Path $env:TEMP 'rc5-check'; New-Item -ItemType Directory -Force $t | Out-Null
Invoke-WebRequest https://github.com/Scorp1o117/plinth/releases/latest/download/latest.json -OutFile "$t\latest.json"
(Get-Content "$t\latest.json" -Raw | ConvertFrom-Json) | Select-Object version, pub_date
(Get-FileHash "$t\latest.json").Hash -eq (Get-FileHash "$work\test-release\0.1.0-rc.5\latest.json").Hash   # True
$u = (Get-Content "$t\latest.json" -Raw | ConvertFrom-Json).platforms.'windows-x86_64'.url
Invoke-WebRequest $u -OutFile "$t\dl-setup.exe"
(Get-FileHash "$t\dl-setup.exe").Hash   # the SHA-256 the build printed, in capitals
node crates\plinth-desktop\tools\verify-updater-sig.mjs "$t\dl-setup.exe" "$work\test-release\0.1.0-rc.5\Plinth_0.1.0-rc.5_x64-setup.exe.sig"
```

Expected: `isPrerelease false`, `isDraft false`, the three asset names, `version 0.1.0-rc.5`, `True`, the same hash as the build, and three `true` lines from `verify-updater-sig`. If any of this is off, fix it before you start the app: a wrong release makes a wrong test.

## 5. Watch rc.4 update itself

Open the installed rc.4 (still the only installed version). Settings -> Updates -> Check for updates. The app also checks by itself, about 8 seconds after start, when the last check is more than a day old. The check in step 3.4 counted as a check, so press the button instead of waiting.

What to see, in order:

1. State "checking", then "update available" with version `0.1.0-rc.5` and the notes: the English line "TEST BUILD 0.1.0-rc.5 ... NOT the 0.1.0 release" and the Chinese line under it.
2. **Automatic mode**: it downloads at once and says the update is ready and installs on the next start. Close Plinth completely (also the tray icon, if it keeps running there) and start it again. The installer runs in passive mode (a small progress window, no questions) and the app opens as rc.5.
   **Notify only mode**: press "Update now and restart". It downloads, checks, stops a running model, starts the installer and the app restarts as rc.5.
3. The log (Help or the diagnostics bundle, `app.log` inside it) has these lines, in this order:
   - `Found version 0.1.0-rc.5 (current 0.1.0-rc.4)`
   - `Downloading 0.1.0-rc.5: https://github.com/Scorp1o117/plinth/releases/download/v0.1.0-rc.5/Plinth_0.1.0-rc.5_x64-setup.exe`
   - `The update package 0.1.0-rc.5 was downloaded (<bytes> bytes) and its signature checks out`
   - then either `Installing 0.1.0-rc.5: stopping the running model first, then starting the installer`, or after a restart `Installing the update 0.1.0-rc.5 downloaded last time`.

To test the second mode, install rc.4 again (the installer upgrades in place or reinstalls), switch the mode, and repeat step 5. Delete nothing from GitHub in between: rc.5 stays the latest release. A repeat run needs a version above the one installed; build 0.1.0-rc.6 the same way if you want a third run.

## 6. Verify the update happened

All of these must hold:

1. Help -> About Plinth shows `0.1.0-rc.5`; Settings -> Updates shows current `0.1.0-rc.5`.
2. ```powershell
   Get-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Plinth | Select-Object DisplayName, DisplayVersion
   ```
   prints `0.1.0-rc.5`, and there is one Plinth entry in "Installed apps", not two.
3. Press "Check for updates" again: the answer is "already the latest version", and the log says `Already the latest version`.
4. Your settings (language, update mode, library folder) and the models are still there. Updating replaces the program, not your data.
5. In automatic mode the first start of rc.5 probably logs `An earlier start already tried to install this update without success. It was dropped and will be checked again later` and removes `<data>\updates\pending.bin` and `pending.json`. Read from the code (the package is marked "attempted" before the installer starts, and nothing marks it done), not yet seen running. If it appears while About shows rc.5, the update worked and only the wording is misleading; record it.

## 7. What to record

Put these in `<work>\test-release\record.md` (and into a build record under `docs\` if the owner wants it kept):

- The commit (`git rev-parse HEAD`) and whether the working tree had other changes.
- For rc.4 and rc.5: file name, size in bytes, SHA-256 (from the build's last line), the build duration.
- Windows version, the update mode used, date and time of each step, how long the check, the download and the install took.
- The baseline answer from step 3.4, word for word.
- The release URL, and the output of the `gh release view` check.
- The log lines from step 5.3 (copy them), and screenshots of: About on rc.4, "update available" with the notes, About on rc.5.
- Anything that differed from this page: an extra prompt, a second window, a long pause, a warning from Windows SmartScreen (the test builds are signed for the updater, not with a Windows code-signing certificate).
- The result in one line: "rc.4 updated itself to rc.5 without help" or the step where it stopped, with the error text.

## When it does not work

| What you see | Likely cause | What to check |
|---|---|---|
| Check says the server cannot be reached | the release is a draft or pre-release, `latest.json` is not an asset with that exact name, or the repository is private | `gh release view` output from step 4; open the `latest.json` address in a private browser window |
| "No update" / already the latest | `latest.json` carries a version that is not above the installed one | the `version` field of the downloaded `latest.json` |
| Signature error, package rejected | the build was signed with another key than the public key inside the installed rc.4 | both builds must use `<work>\secrets`; `node crates\plinth-desktop\tools\verify-updater-sig.mjs <setup>` on the uploaded file |
| The installer starts but the version stays rc.4 | the installer refused to replace it, or the app was restarted before the update was installed | `<data>\updates\pending.json` (`attempted`), the log lines after "Installing" |
| After a failed build `git status` shows Cargo.toml, Cargo.lock or tauri.conf.json changed | the script was killed hard (power, `taskkill`) before it could restore | `git checkout -- Cargo.toml Cargo.lock crates/plinth-desktop/tauri.conf.json` |

## After the test

The rc.5 release stays online and stays the "latest" release until another normal release is created. When the real 0.1.0 is published later it becomes the latest, and an installed rc.5 will update to it (`0.1.0-rc.5 < 0.1.0`). Whether to delete the test release in between is the owner's decision: deleting it (`gh release delete v0.1.0-rc.5 --cleanup-tag`) makes `latest.json` disappear, so installed test builds then report the server as unreachable.

## Checks that need no build

```powershell
pwsh scripts\test-release-build.ps1              # -DryRun with and without -Version, with -TestRelease, with bad input
cd crates\plinth-desktop
node --test tools\test-make-latest-json.mjs      # version rules and make-latest-json checks, with a key pair the test generates
node --test tools\test-release-build-e2e.mjs     # the whole script in a scratch repo with a fake cargo and a fake tauri
```

## What the first run showed that differs from this page

- **No local http server for the negative test.** A release build only talks https to the update address (the updater plugin refuses http outside debug builds; the app says The update address must use https.), loopback included. The refusal proof therefore serves its manifests from https://httpbin.org/base64/<manifest> and points them at the published rc.5 asset (proof-selfupdate.mjs negative, needs rc.5 published). The local-server cases of proof-update.mjs need the debug test build.
- **Step 5.3, notify mode:** the last two log lines (The update package ... signature checks out, Installing ...) are written within milliseconds of the exit and could not be read from outside. Automatic mode shows all of them.
- **Step 6.5 is confirmed:** the first start of rc.5 after an automatic update logs An earlier start already tried to install this update without success. It was dropped and will be checked again later and removes pending.bin and pending.json, although the update worked. Only the wording is misleading.
- **The Windows list also holds an old Plinth 0.3.1 entry** (the earlier prototype). The check in step 6.2 counts the entries named exactly Plinth.
- The download counters in the GitHub API stayed at 0 after the downloads; the proof of the source is the log line with the asset URL and the SHA-256 of the kept package.
