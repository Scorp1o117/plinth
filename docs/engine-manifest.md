# The signed engine manifest: what Plinth trusts when GitHub is not reachable

Status: implemented in `crates/plinth-engines/src/engine_manifest.rs` and `crates/plinth-engines/src/update/trust.rs`,
0.1.8. **The public key compiled into Plinth is the release key `A7C4E2D19B6F3058`**; the repository's test fixtures
are signed with a different test key (`8B4C0D1E2F3A4B5C`) that no released Plinth accepts — see "What is left" at
the end.

## Why it exists

Before 0.1.8 an engine update had two sources of a checksum: Plinth's compiled-in pins, and `api.github.com` itself.
A mirror could carry the bytes but never vouch for them (`ChecksumTrust::MirrorOnly` was never installed), for the good
reason that a mirror serving a forged build can serve a matching checksum with it. In mainland China, without a VPN,
`api.github.com` is not reachable, so:

* the file could be downloaded perfectly well through a mirror, and
* every update still ended in "can't verify".

The signed engine manifest is the missing channel: the project publishes the list of versions it has verified, in a
document signed with a key Plinth holds the public half of. It is one more file, and the mirrors carry it exactly as
they carry the engine archives.

## The document

`engine-manifest.json` (published as a release asset of `Scorp1o117/plinth`, tag `engine-manifest`), UTF-8 JSON:

```json
{
  "schema": 1,
  "sequence": 7,
  "generated_at": "2026-02-01T00:00:00Z",
  "expires_at": "2099-01-01T00:00:00Z",
  "next_keys": [ { "id": "3D9E5F6A7B8C9D0E", "key": "<42-byte base64 minisign public key>" } ],
  "engines": {
    "llama_cpp": {
      "versions": [
        {
          "version": "b12971",
          "release": "v1.1.1",
          "assets": [
            { "name": "llama-b12971-bin-win-cuda-13.5-x64.zip", "size": 234761050, "sha256": "<64 hex>" }
          ]
        }
      ]
    },
    "strata":     { "versions": [ … ] },
    "polystrata": { "versions": [ … ] },
    "basalt":     { "versions": [ … ] }
  }
}
```

| Field | Meaning | Rule |
|---|---|---|
| `schema` | document version | anything but `1` is skipped as "this Plinth does not read it"; the walk goes on |
| `sequence` | publication counter | a document lower than the highest already accepted is refused as a replay |
| `generated_at` | when it was made | informational |
| `expires_at` | RFC 3339, optional | a document past it is skipped: a signature proves who wrote a list, not that the list is still current |
| `next_keys` | keys for later documents | adopted **only** from a document a trusted key signed (that is the rotation) |
| `engines.<id>.versions[].version` | the engine version (`b12971`, `0.1.77`, `v0.6.2`) | the `assets` names are the files of that version |
| `assets[].name` | the file name exactly as upstream publishes it | files are matched by name only, never by position |
| `assets[].size` / `sha256` | the exact size and SHA-256 of the file | both are checked after the download |

The file `engine-manifest.json.minisig` next to it holds the minisign signature (4 lines: untrusted comment,
`ED`-prehashed signature, trusted comment, signature of the trusted comment). Plinth reads the signature **before** any
field of the document.

## Trust flow

Where the expected size and SHA-256 of an engine file come from, strongest first:

1. **Plinth's own pins** (`crate::assets`, `llama_cpp::catalog`) — as trusted as the binary. `ChecksumTrust::Pinned`.
2. **The signed engine manifest** — `ChecksumTrust::SignedManifest`, as strong as a pin: the same project signs it. The
   document is fetched from the official address first and then through every configured mirror in order, and cached
   for the life of one `Updater` (four engines are checked in a row). Each document and its detached signature come
   from the same origin.
3. **`api.github.com`**, asked directly with the user's own token when there is one — kept as an additional source,
   never the only one. `ChecksumTrust::GithubOfficial`.

A mirror's own answer (`MirrorOnly`) is never installed by itself. The install also refuses what no source could vouch
for, with a message that names every source asked and what it said — never a bare "can't verify".

The release *information* (which version is the latest) comes from GitHub's API through the mirrors, or from the web
redirect, as before. When neither can be read at all, the signed list is the last source: the version it names for this
engine and platform, with its files, sizes and checksums, is a complete target. That is the "pinned build from the
signed list" path.

## Rules, and where each one is tested

| Rule | Behaviour | Test |
|---|---|---|
| **Signature first** | the signature is verified before the document is parsed; a document whose bytes changed, or that another key signed, is `Problem::Signature` | `engine_manifest::tests::the_signature_is_checked_before_anything_else_and_a_changed_byte_stops_the_walk`, `…::a_document_signed_by_a_key_plinth_does_not_trust_is_refused` |
| **The comment names the document** | the trusted comment must name `engine-manifest.json` and the document's `sequence`, so a signature cannot be paired with another document that parses | `…::the_trusted_comment_must_name_this_file_and_this_sequence` |
| **A signature mismatch stops the walk** | `Problem::stops_the_walk()` is true: the next mirror is *not* asked and `api.github.com` is not used as a consolation; the update fails at `verify` with `update_manifest_rejected` | `…::a_bad_signature_from_one_source_stops_the_walk_instead_of_trying_the_next` |
| **Rotation** | `next_keys` is adopted only from a document a trusted key signed; the adopted keys and the sequence live in `<library>/cache/engines/manifest-trust.json`, so a rotation survives a restart; the compiled-in keys are never dropped | `…::a_rotation_is_adopted_only_from_a_document_a_trusted_key_signed` |
| **Replay** | a document with a lower `sequence` than the accepted one is `Problem::Replay` and is skipped (the next source may still be asked) | `…::an_older_document_is_not_a_replacement_and_a_newer_one_is` |
| **Expiry** | `expires_at` in the past is `Problem::Expired`, skipped, the next source is asked | `…::an_expired_or_unknown_document_is_skipped_and_says_so` |
| **Downgrade** | the manifest cannot move an engine backwards: `check`/`update` refuse a build that is not newer than the installed one (`resolve_llama`'s `not_newer`, `offered_is_newer` for the other three). Only the compiled-in pins install a build on purpose | `tests/update.rs` (`update_to_the_same_or_older_build_…`), `update::other::tests::…` |
| **Disagreement** | a file whose manifest checksum or size contradicts a pin, a mirrored answer, `api.github.com` or a second document is a conflict: nothing is downloaded | `update::trust::tests::a_disagreement_with_another_source_is_a_conflict_and_never_silently_resolved` |
| **Structural failure only** | "no compatible asset" (no file for this platform/backend) is the only thing that blocks on structure; every other problem names the source and the cause | `update::tests::a_build_from_the_signed_list_is_a_whole_target_and_asks_no_api` |
| **Mirrors** | the official document is tried first, then every configured mirror with one bounded attempt each; a document and its signature stay on the same origin. Engine archives still try every mirror first and the official address last | `update::manifest_access::configured_mirror_resolves_a_signed_llama_target_when_github_is_unavailable`, `mirrors::tests::…` |

## Building and publishing a document

```sh
# once: the release key pair (its private half stays in D:\Workspace\plinth\secrets, never in the repository)
node scripts/engine-manifest.mjs gen-key --id A7C4E2D19B6F3058 --out D:\Workspace\plinth\secrets\engine-manifest

# write engine-manifest.json (the versions Plinth has verified, with the SHA-256 of every file) …
# sign it (its 4-line .minisig is what Plinth reads)
node scripts/engine-manifest.mjs sign engine-manifest.json engine-manifest.key --pub engine-manifest.pub  # writes file:… sequence:<n>

# check it the way Plinth does
node scripts/engine-manifest.mjs verify engine-manifest.json --pub engine-manifest.pub
```

A key made by the `minisign` command line works as well — `minisign -S -s engine-manifest.key -m engine-manifest.json`
writes the same format. `extras/` is not needed: the manifest is one small file.

Publish both files as release assets under the `engine-manifest` tag (replacing the previous ones, with a higher
`sequence`). **Always mark that release as a pre-release.** It carries no `latest.json`, and if GitHub selects it as
`/releases/latest` the app's GitHub update source (`releases/latest/download/latest.json`) 404s and existing clients
lose that source; a pre-release keeps the newest app release as Latest while direct tag URLs and mirrors still work.
Every mirror that proxies `github.com` carries them.

### The published document (sequence 1)

`engine-manifest.json` sequence 1 is signed by the release key `A7C4E2D19B6F3058` and lists 31 files of four engines:

| Engine | Version | Release | Files |
|---|---|---|---|
| `llama_cpp` | `b12971` | `b12971` | all 12 pinned x64 assets: Windows CPU, Vulkan, CUDA 12.4 and CUDA 13.5 (binary and runtime each), Linux CPU, Vulkan, CUDA 12.8 and CUDA 13.5 (binary and runtime each) |
| `strata` | `0.1.77` | `v0.2.29` | Windows and Linux CUDA 12/13 engine packages, Windows and Linux control bundles |
| `strata` | `0.1.76` | `v0.2.28` | the three Windows HIP packages (RDNA 2, RDNA 3, rx9070) |
| `strata` | `0.1.74` | `v0.2.27` | the Windows SYCL package |
| `polystrata` | `0.1.66` | `v0.2.20-poly.12` | Windows CUDA 13 and the five Windows HIP packages, Linux CUDA 13 |
| `basalt` | `v0.7.1` | `v0.7.1` | the Windows x64 and Linux x64 release archives |

Every entry was checked twice before it was signed: its size and SHA-256 are exactly what the compiled pin in
`llama_cpp::catalog` or `crate::assets` carries, and both are also what the GitHub release API publishes (`size` and
the file's `digest`) for that tag. A pin that disagreed with the release would have been left out, not edited to
match.

What the document deliberately does **not** list, and why — none of it is a release asset whose digest a release
actually publishes:

* the files Plinth builds or fetches outside a release — `basalt` v0.6.2's locally built `basalt.exe`, the Basalt and
  PolyStrata source zips from `codeload`, Strata's `make_profile.py` from `raw.githubusercontent.com`, and the CUDA
  runtime redistributables from `developer.download.nvidia.com`. Those stay pinned by the binary only; the signed
  list adds nothing it could not verify.
* llama.cpp's upstream assets for platforms Plinth does not install (arm64, macOS, ROCm, SYCL, OpenVINO, the UI
  archive, the XCFramework).

An omitted file is `Verdict::NotListed`: the list changes nothing about it, and the pin or `api.github.com` still
answers, so omission is a gap in coverage, never a failure.

## What is left

* **The release key** is in place: `PINNED_KEYS` in `crates/plinth-engines/src/engine_manifest.rs` holds the release
  key `A7C4E2D19B6F3058`, whose private half lives in `D:\Workspace\plinth\secrets` and never enters the repository.
  The fixtures are signed with the test key `8B4C0D1E2F3A4B5C` (`crates/plinth-engines/tests/fixtures/engine-manifest/
  keys/test-key-a.pub`) and the tests check them against that key, never against the release key;
  `engine_manifest::tests::the_production_key_is_not_the_fixture_key` fails if the two ever become the same key.
* **The list is published** under the release tag `engine-manifest` (sequence 1). It has to be regenerated, with a
  higher `sequence`, whenever an engine version is verified; until then the published document keeps describing the
  versions it was signed with, which is what the replay rule is for.
* **The other three engines** get their checksums from the list when the release information came through a mirror
  (`strata`/`polystrata`/`basalt` sections). They have no signed-list-only *resolution* path yet (their release feed is
  still the source of "which package belongs to this release"); that is the next step if it is wanted.
* **Windows and Linux CUDA runtime files** of llama.cpp are in the list like every other asset; a document that omits
  one makes the update of that backend stop with the file named.
