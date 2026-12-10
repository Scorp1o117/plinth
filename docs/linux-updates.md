# Updates on Linux (0.1.7)

The Windows build updates itself through `tauri-plugin-updater`: a minisign signature in `latest.json` is checked against
the public key in `tauri.conf.json`, and the NSIS installer replaces the old build. The Linux packages cannot use that
path (the bundler produces no updater artifact and no key is held in CI), so they have their own flow, and they are
honest about what it can and cannot do.

## The two packages do not share a flow

| | AppImage | `.deb` (dpkg) |
| --- | --- | --- |
| How the app knows | `APPDIR` / `APPIMAGE` are set by the AppImage runtime | the executable is the packaged `/usr/bin/plinth-desktop` |
| What a newer release does | downloads the new `.AppImage` **beside** the running file, checks the sha256 and the size from `latest.json`, `chmod +x`, renames it over the running file | downloads the new `.deb` into your downloads folder and checks it the same way |
| What is replaced | the running AppImage file (the person's own file; no root) | `apt` installs it, run by the person |
| What the page offers | "Download update", then "Restart Plinth" | the command `sudo apt install ./Plinth_<version>_amd64.deb`, "Copy the command", "Open downloads folder" |
| Previous version | kept as `<name>.old` beside the new file until the next **successful** start | the package manager keeps the package database; there is no file kept by Plinth |
| Root at any point | never | only in the command the person runs |

The update mode in Settings applies the same way as on Windows: **auto** downloads (and, for an AppImage, replaces the
file) as soon as a newer release is found, and the card offers the restart; **remind** only announces the version with
a notification and waits for "Download update".

The app never calls `sudo` or `pkexec`, and never writes outside the folder of the running AppImage or the person's
downloads folder. An AppImage in a folder the person cannot write to (for example `/opt`, owned by root) simply fails
the rename: the state says so and the installed file is unchanged.

## Trust model, and its limits

The Linux packages are **not signed**. The whole integrity check is:

1. `latest.json` is fetched over **HTTPS** (or plain `http` to this machine only, for a test server) from the release
   manifest address: `https://github.com/Scorp1o117/plinth/releases/latest/download/latest.json`, or the address in
   Settings when one is set.
2. The package address in the manifest must be a **GitHub release asset of this repository**:
   `https://github.com/<owner>/<repo>/releases/download/v<version>/<file>`. Any other host, another repository, another
   scheme, credentials in the address, or a file name that is not a plain `<file>.AppImage` / `<file>.deb` is refused
   before a byte is written.
3. The download must match the **sha256 and the byte size** the manifest names. A short body, a longer body, or a
   different digest is refused, the downloaded file is removed and the running install is untouched.

So an attacker who can serve you a different `latest.json` over HTTPS (that is, who controls GitHub or the TLS chain)
can also change the checksum. What this does prevent is a mirror, a stale file, a truncated download, or a plain-http
substitution. If that matters for you, build from source or check the release page's checksums by hand.

`latest.json` has this shape (the Windows entry is unchanged; the Linux entries carry no signature, which is why they
carry a checksum):

```json
{
  "version": "0.1.7",
  "notes": "Plinth 0.1.7",
  "pub_date": "2026-02-01T00:00:00Z",
  "platforms": {
    "windows-x86_64": {
      "signature": "…minisign…",
      "url": "https://github.com/Scorp1o117/plinth/releases/download/v0.1.7/Plinth_0.1.7_x64-setup.exe"
    },
    "linux-x86_64": {
      "appimage": {
        "version": "0.1.7",
        "url": "https://github.com/Scorp1o117/plinth/releases/download/v0.1.7/Plinth_0.1.7_amd64.AppImage",
        "sha256": "…64 lowercase hex…",
        "size": 123456789
      },
      "deb": {
        "version": "0.1.7",
        "url": "https://github.com/Scorp1o117/plinth/releases/download/v0.1.7/Plinth_0.1.7_amd64.deb",
        "sha256": "…64 lowercase hex…",
        "size": 12345678
      }
    }
  }
}
```

Each entry's `version` must equal the manifest's `version`; a manifest whose numbers disagree is refused rather than
gated on. `0.1.7-rc.1 < 0.1.7` as usual, so a prerelease is never offered to a release build.

## The code

- `crates/plinth-core/src/appupdate.rs`: the manifest, the version gate, the address rules, the sha256/size check and the
  AppImage replacement. Unit-tested on any platform (the replacement tests are `#[cfg(unix)]`), so the Linux CI job
  (`cargo test -p plinth-core --lib`) covers them.
- `crates/plinth-desktop/src/real/linuxupd.rs`: the download, progress, state, the restart, the "open the folder"
  action, and the check that runs at start. The card is drawn from `ui/js/linuxupdate.js`, which replaces the Windows
  update card only on an AppImage or a dpkg install; a dev build keeps the Windows-style card.

A restart passes the old process's pid to the new one (`PLINTH_WAIT_PID`), which waits for it to exit before it opens the
gateway, so the port is free by the time the new build binds it (bounded at about ten seconds, so a stale pid never hangs
the start).

The `.old` fallback is removed at the **next successful start** (`finish_start`), which is the start that actually runs
the replaced file. If the new AppImage cannot start, `<name>.old` is still there and can be renamed back by hand.

## What a release must do

1. Build and publish, as assets of tag `v<version>`: `Plinth_<version>_x64-setup.exe` (+ `.sig`), and the Linux bundles
   `Plinth_<version>_amd64.deb` and `Plinth_<version>_amd64.AppImage` (the names the bundler produces).
2. Generate the manifest with the Linux files given, so the entries and their checksums are added to the Windows one:

   ```bash
   node crates/plinth-desktop/tools/make-latest-json.mjs Plinth_<version>_x64-setup.exe latest.json \
     --notes "<release notes>" \
     --linux-appimage Plinth_<version>_amd64.AppImage \
     --linux-deb Plinth_<version>_amd64.deb
   ```

   The tool checks the Windows signature against the public key as before and checks, for each Linux file, that the name
   carries the manifest version, that the URL is that tag's release asset over HTTPS, and that the sha256 is 64 hex
   characters and the size is the real size. It writes `latest.json` only when every check passes.
3. Upload `latest.json` as an asset of that release, so `releases/latest/download/latest.json` serves it.

Without the two `--linux-*` flags the manifest is the Windows-only one it was, so an older release process still works.

## What still needs a real release to verify

- The **deb** flow end to end: a dpkg install detecting itself, downloading the new `.deb` from a real release asset,
  and `sudo apt install ./…` upgrading over the running version. Locally only the decision (command text, refusal rules,
  "never a self-replace") is exercised.
- The **AppImage** flow against a real hosted release asset: the redirect to GitHub's asset host, the progress bar, the
  rename over a file the person owns, and the restart actually running the new build.
- The 0.1.7 → 0.1.8 manifest itself (the 0.1.6 manifest has no `linux-x86_64` key, so a Linux 0.1.6 build reports "no
  package for this install" instead of updating; the first in-app Linux update is 0.1.7 → later).

## What was run for this change

- `cargo test -p plinth-core --lib appupdate` in WSL (Ubuntu, `Plinth-Linux`): 11 passed, 0 failed. This exercises the
  real replacement: a verified file is renamed over the running AppImage, the old bytes are kept at `<name>.old`, the
  mode is made executable, a partial download and a file in another folder are refused with the old bytes intact, and
  `finish_start` removes the fallback.
- `node --test tools/test-linux-update.mjs`: 8 passed (the card's states, buttons and command for both packages, and
  that every key exists in `en.json` and `zh-CN.json`).
- `node --test tools/test-make-latest-json.mjs`: 25 passed (the Windows checks unchanged, the Linux entries, and a
  refused Linux file writing no manifest).
- `node tools/check-i18n.mjs`: ok, both catalogs and both new language keys.
