# The signed update channel (0.1.8)

Plinth updates itself from metadata (`latest.json`) and package files. Before 0.1.8 the Windows installer was signed but
the metadata was not, and Linux trusted the metadata only because it came from `github.com` over HTTPS. In mainland
China without a VPN that address is exactly what is blocked, so the metadata must be able to come from a mirror without
weakening anything.

The rule this document implements:

> A mirror may serve the bytes. A mirror cannot change the bytes.

A detached minisign signature over the exact `latest.json` bytes makes that true for the metadata. The package keeps its
own check: the Windows installer's signature (checked by `tauri-plugin-updater`, with the signed version bound to the
announced version) and the Linux SHA-256 + size from the signed manifest (checked by `plinth_core::appupdate`).

## 1. What is published

| File | Where | What it is |
|---|---|---|
| `latest.json` | GitHub release asset (`releases/latest/download/latest.json`) and `https://plinth.sc117.org/updates/latest.json` | The manifest, **byte for byte** the same in both places |
| `latest.json.minisig` | Same two places | Detached minisign signature over those bytes |
| `latest.json.pub` | `https://plinth.sc117.org/updates/latest.json.pub` | The public key that made the signature, for a person checking by hand |
| installer / `.deb` / `.AppImage` | GitHub release assets, or a configured mirror | The packages. **Never on Pages.** |

Pages carries metadata only. No binary, installer or model byte is ever served from `plinth.sc117.org`.

The manifest shape is unchanged from 0.1.5+ (Windows entry signed by the Tauri updater key; Linux entries with
`version`, `url`, `sha256` and `size`, plus the `url`/`signature` fields older Tauri clients need on the
`linux-x86_64` object). Nothing was removed or renamed, so a 0.1.5–0.1.7 client reads the same file it always read and
ignores the extra `.minisig` and `.pub` files.

## 2. The signature

The format is a normal minisign detached signature, so `minisign -Vm latest.json -p latest.json.pub` also works:

```
untrusted comment: signature from plinth manifest key 8BB42A4B699AD8C2
RUSCJppSyq0i8h/rETg4wKj9D6sv982rpVmf35YAX5v6r9xrHU4hKHA...
trusted comment: timestamp:1780000000	file:latest.json	version:0.1.8
XqBbRDC+PM6Ww5Z5wEpZmL2J8sKOSDm4pfeHAWz6Nvys+mgp8NdMRITKRR/ocSnyOYQHcQyWbMfLf...
```

* The file signature covers the **exact bytes** of `latest.json`. Reformatting, reordering keys or editing one character
  breaks it.
* The trusted comment names the file and the version. The client requires `file:latest.json` and
  `version:<the manifest's version>`, so a signature cannot be paired with different bytes that happen to parse.
* Both minisign forms are accepted: the default pre-hashed form (`ED`, BLAKE2b-512 of the bytes) and the legacy form
  (`Ed`, the bytes themselves). The form is chosen by the release key when it signs; a mirror cannot switch it.

### Generating the key

```bash
node crates/plinth-desktop/tools/make-update-key.mjs \
  --out  <work>/secrets/update-manifest.key \
  --pub-out <work>/secrets/update-manifest.key.pub
```

The secret file holds a raw 32-byte Ed25519 seed and an 8-byte minisign key id, with owner-only permissions where the
platform has them. The tool prints only the paths and the **public** key id. It refuses to overwrite an existing key.

This key is **separate from the Tauri updater key** in `tauri.conf.json` (the one that signs the installer). Rotating the
metadata key does not invalidate a single published installer, and vice versa.

### Signing

```bash
node crates/plinth-desktop/tools/sign-latest-json.mjs latest.json \
  --key <work>/secrets/update-manifest.key \
  --pub-out latest.json.pub
```

* Reads the file as bytes, reads the version from the JSON, signs, verifies its own output with the same checks the
  client makes, and writes `latest.json.minisig`.
* A secret can also come from an environment variable: `--key-env PLINTH_UPDATE_SIGN_KEY`. It must hold the base64
  32-byte seed. Without a `key-id:` line the tool derives a stable id from the public key, and `--pub-out` writes the
  matching public file.
* A signature for the same version is kept, not silently re-created (a published signature should not churn); `--force`
  re-signs deliberately.
* The seed and the private key are never printed.

### Embedding the key in the app

`crates/plinth-desktop/release-config.env` (or the environment variable of the same name at build time):

```
PLINTH_UPDATE_MANIFEST_KEYS=<second line of update-manifest.key.pub>
```

More than one key, separated by commas or whitespace, is the rotation window. `build.rs` fails the build if an entry is
not a 42-byte Ed25519 minisign key, so a typo cannot ship as "updates are silently refused".

The checked-in file leaves this **empty** until the owner generates the release key. Empty is the migration mode (§6).

## 3. Trust flow in the client

Both platforms use `crates/plinth-desktop/src/real/updchannel.rs`; the pure decisions are in
`crates/plinth-core/src/appupdate/trust.rs`.

1. Build the ordered source list (§4).
2. For each source, fetch `<manifest>` (8 s timeout, 1 MiB cap, https or loopback http for tests).
3. Fetch `<manifest>.minisig`. A 404 is "this source predates the signed channel" and is skipped to the next source. Any
   other failure is a network failure and is skipped too.
4. **Verify the signature before parsing the manifest.** A signature that is present and wrong is fatal: the walk stops,
   nothing is installed, and the card shows `app_update_signature`. A missing one is `app_update_signature_missing`.
5. Parse the manifest, check the trusted comment names this version, then gate it (§5).
6. Only then is a URL, `sha256` or `size` used:
   * **Windows**: the verified JSON is handed to `tauri_plugin_updater::Updater::restore_update`, with the package URL
     rewritten through the mirror base if one is configured. The plugin still verifies the installer's minisign
     signature and that its signed trusted comment names this version.
   * **Linux**: `trust::plan_via` applies the mirror base, checks the file name and the approved host, and the download
     must match the manifest's `sha256` and `size` (`appupdate::verify_file`). A mismatch removes the download and leaves
     the installed copy untouched.
7. The accepted `{version, pub_date}` is written to `<data>/updates/manifest-state.json`.

A pending Windows package is verified again at the next start: the manifest bytes and signature are stored in
`pending.json`, the signature and gate run again, and `Update::verify` checks the package before the installer runs. A
`pending.json` written by 0.1.7 (no manifest fields) is used as before; the installer signature still binds the version.
That is the migration exception, and it is logged.

## 4. Sources and fallback

The order is:

1. `update_sources` entries, in the order saved (user mirrors).
2. The legacy `update_endpoint` setting, if set.
3. The GitHub release asset: `https://github.com/<repo>/releases/latest/download/latest.json`.
4. The signed Pages copy: `https://plinth.sc117.org/updates/latest.json`.

Duplicate manifest addresses are asked once. `update_sources` accepts a URL or
`{ "label": "...", "manifest": "https://.../latest.json", "package_base": "https://mirror.example" }`; it is validated
when saved and again when used (a hand-edited file cannot shift the order silently). The Settings card edits one manifest
URL per line and one global package mirror; a per-source `package_base` is a settings-file feature, and the global
`update_package_base` field covers the common China setup.

Fallback rules:

| Result of a source | Next source? | Why |
|---|---|---|
| Timeout, TLS error, DNS error, non-2xx, body over the cap | yes | the source is unreachable |
| No `.minisig` (404) and this build requires one | yes | an old mirror, not an attack |
| Signature present and invalid, or trusted comment wrong | **no** | an attack signal; stop and refuse |
| Unsigned manifest and this build requires a signature | yes | same as "no `.minisig`" |
| Manifest is not JSON / a version or URL is malformed | yes | a broken mirror |
| Version below the installed one (downgrade) | yes | a stale mirror; a newer one may follow, but the downgrade is never offered |
| `pub_date` stale, in the future, or a replay | yes | a stale or replayed mirror |
| Accepted | stop | this is the manifest |

If every source fails, the card names the most useful cause: a bad signature first, then a stale/downgrade cause, then
"unreachable". The log lists every source and its reason, so a China user can see which mirror was tried.

### Mirrors and package URLs

A manifest always names this repository's GitHub release asset:
`https://github.com/<owner>/<repo>/releases/download/v<version>/<file>`.

A configured mirror base is applied with the explicit, well-known shape used by `gh-proxy` and its siblings:

```
<mirror-base>/<official github asset url>
e.g. https://gh-proxy.com/https://github.com/Scorp1o117/plinth/releases/download/v0.1.8/Plinth_0.1.8_x64-setup.exe
```

The base is validated: `https`, a real host, no credentials, no port, no query/fragment, no `..`. The official URL must
be that repository's release asset. The result is then checked again by recomputing the expected host and path, so
`https://gh-proxy.com.evil/...` or a changed repository path is not approved. There is no text replacement of a prefix
anywhere in the path.

`update_package_base` (the "Package mirror" field in Settings → Updates, also settable in `desktop-ui.json`) applies to
whichever source served the manifest, so Pages can provide the signed metadata and a mirror can provide the package.
Pages itself is refused as a package base. The "Update sources" field in the same card edits one manifest URL per line.

## 5. Anti-rollback and anti-replay

Every accepted manifest must pass all of these:

| Rule | Refusal code |
|---|---|
| The version is a plain semver and **greater than the installed version**; equal is "up to date"; lower is a downgrade | `app_update_downgrade` |
| The manifest's `pub_date` is a valid RFC 3339 UTC time (`YYYY-MM-DDTHH:MM:SSZ`, fractional seconds allowed) | `app_update_other` |
| `pub_date` is not more than **400 days** old | `app_update_stale` |
| `pub_date` is not more than **48 hours** in the future (clock-skew allowance) | `app_update_stale` |
| `pub_date` is not older than the last accepted manifest's `pub_date` | `app_update_stale` (replay) |

The state file is `manifest-state.json` next to the pending package. A missing or unreadable record means "no previous
manifest" rather than a trusted one. The bounds are constants in `trust.rs` (`DEFAULT_MAX_AGE_DAYS`, `FUTURE_SKEW_SECS`)
and are deliberately generous: an old release with no newer one is a dead channel, not a reason to accept a replay.

Linux keeps the existing NSIS/`apt` behaviour: the `.deb` is downloaded and the person runs `sudo apt install`; the
AppImage replaces itself and keeps `<name>.old` until the next successful start. Neither path changes here.

## 6. Migration (0.1.5–0.1.7) and the first signed release

Old clients:

* read `latest.json` exactly as before; the extra `.minisig`/`.pub` files are invisible to them;
* keep verifying the Windows package with the Tauri updater key;
* keep refusing a Linux package that is not the GitHub release asset (that is correct for a client that cannot verify the
  manifest).

The new client:

* with **no** manifest key embedded (the checked-in default until the owner generates the key) accepts the old unsigned
  manifest and says in the update card that it was not signed. It still refuses a package whose own signature or
  sha256/size fails. This is the migration window.
* with a key embedded **requires** the detached signature. An unsigned manifest is skipped to the next source; if no
  source serves a signature, nothing is installed.

Release sequence for the first signed channel:

1. Generate the key pair (§2). Keep the secret out of git and out of logs; put it where the release build and the Pages
   workflow can read it (`PLINTH_UPDATE_SIGN_KEY_FILE` locally, `PLINTH_UPDATE_SIGN_KEY` secret in CI).
2. Build the release with `PLINTH_UPDATE_MANIFEST_KEYS=<public key>` so the 0.1.8 client requires signatures, and sign
   `latest.json` with `tools/sign-latest-json.mjs`. Upload `latest.json` and `latest.json.minisig` as release assets.
3. Publish the same two files on Pages (the `pages.yml` job does this on `release: published`).
4. Keep publishing both files for every later release. A release that forgets the signature only affects clients that
   already require it; they say so instead of installing anything unsigned.

### Key rotation

1. Generate a second key pair.
2. Build and release a version that embeds **both** public keys
   (`PLINTH_UPDATE_MANIFEST_KEYS=<old>,<new>`). This release can still be verified by the old key.
3. Start signing with the new key. Clients that have the two-key build accept either.
4. After the migration build has replaced the supported clients, release a build that embeds only the new key.

Never remove the old key from the build that still has to accept manifests signed with it. A client that embeds only the
new key refuses manifests signed by the old one, by design.

## 7. What remains for the release-key setup

No release key was generated, configured or published by this change. The checked-in build leaves
`PLINTH_UPDATE_MANIFEST_KEYS` empty (migration mode), and every test key is generated inside the test's temporary folder.

Before the first signed release the owner must:

1. Generate the metadata key (`tools/make-update-key.mjs`) and store the secret in the release machine's secret folder
   and in the repository's `PLINTH_UPDATE_SIGN_KEY` Actions secret (the base64 seed).
2. Set `PLINTH_UPDATE_MANIFEST_KEYS` for the release build (or put the public key in `release-config.env`); decide whether
   the first signed release also raises the migration mode to "required" for 0.1.8 clients.
3. Confirm the Pages domain (`plinth.sc117.org`) is the Pages custom domain and that `/updates/` is served from the
   deployed artifact.
4. Run one real release end to end and check: both files on the release and on Pages, `minisign -Vm latest.json -p
   latest.json.pub` true, a 0.1.7 client still updating from the same manifest, a 0.1.8 client refusing a deliberately
   tampered mirror, and a mirror download whose SHA-256 matches the signed manifest.

Not done here: changing the release keys, publishing anything, or moving binaries to Pages.

## 8. Where the code and tests are

| Piece | File |
|---|---|
| Manifest, package URL rules, sha256/size | `crates/plinth-core/src/appupdate.rs` |
| Signature, trust modes, gate, sources, mirror rewrite, `plan_via` | `crates/plinth-core/src/appupdate/trust.rs` |
| Rust tests (no network): signature accept/reject/tamper, key ids, downgrade, replay, stale/future, source parsing, mirror rewrite/approval, Linux plan, migration manifest | `crates/plinth-core/src/appupdate/trust/tests.rs` |
| HTTP source walk, state file, Windows/Linux hand-off | `crates/plinth-desktop/src/real/updchannel.rs` |
| Windows update flow and pending re-verification | `crates/plinth-desktop/src/real/updater.rs` |
| Linux update flow | `crates/plinth-desktop/src/real/linuxupd.rs` |
| Key generation and signing | `crates/plinth-desktop/tools/make-update-key.mjs`, `tools/sign-latest-json.mjs` |
| Node tests for both tools | `crates/plinth-desktop/tools/test-update-signing.mjs` |
| Pages publishing (site + `/updates/`) | `.github/workflows/pages.yml` |
| Optional signing during the Windows build | `scripts/release-build.ps1` |

Run:

```bash
cargo test -p plinth-core --lib appupdate
cd crates/plinth-desktop && node --test tools/test-update-signing.mjs
```
