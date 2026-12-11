# Network audit — China mainland, no VPN, no system proxy (0.1.8 planning)

Read-only audit of commit `a296942`. No product code was changed and nothing was merged; this file is the whole
deliverable.

Scope: a person in mainland China, without a VPN and without a system proxy, must be able to

1. discover models,
2. download them,
3. install and update the four engines,
4. update Plinth itself,

without weakening any signature or hash check. "No VPN, no system proxy" matters because the only network controls
Plinth has today are (a) the ordered endpoint/mirror lists in `settings.json`, (b) the optional per-app proxy setting,
and (c) the system proxy when no per-app proxy is set. The spec rules out (c) as a solution and does not assume a
local proxy.

The audit is static: source, tests, release tooling and the existing docs were read. §10 lists every statement that
cannot be settled without running against a blocked network.

---

## 1. Summary

Plinth already has more China-facing machinery than its UI shows, but the machinery is split across three unrelated
mechanisms, and the most important one — "a checksum must come from GitHub's own API" — is the one that fails
precisely when GitHub is unreachable.

| Journey | What happens today without GitHub/Hugging Face direct access | Verdict |
|---|---|---|
| Discover a model | Search, probe, catalog refresh and starters all go through the Hugging Face client. `hf-mirror.com` is the first default endpoint, so this works only as long as hf-mirror.com does. ModelScope can serve bytes but is never searched, probed or planned. | **P0 gap** |
| Download a downloaded-once-known model | Works: `hf-mirror.com` first, `huggingface.co` second; ModelScope bytes can be tried before or after (opt-in). The plan's SHA-256 still comes from Hugging Face, so `ModelScope only` cannot make a plan at all. | Partial |
| Install an engine the first time | llama.cpp: **no mirror at all** (`vec![a.url()]`, GitHub direct). Strata/PolyStrata/Basalt: one hardcoded mirror (`gh-proxy.com`) for `github.com` files only; `codeload.github.com`, `raw.githubusercontent.com` and NVIDIA have no mirror; the user's own mirror list is ignored. | **P0 gap** |
| Update an engine | Metadata can come through the configured mirrors, but installing a **new** build requires `api.github.com` for the checksum and is refused otherwise ("can't verify"). Only the pinned releases are installable. | **P0 gap** |
| Update Plinth | Windows: `latest.json` and the setup come from `github.com` (`releases/latest/download/...`). The endpoint setting can point at a mirror, but the package URL inside the manifest is used verbatim, so that mirror must rewrite it. The minisign signature keeps this safe. Linux: the package URL **must** be a `github.com` release asset and the SHA-256's only trust anchor is the HTTPS transport from GitHub, so a mirror is refused by design. | Windows partial, **Linux P0 gap** |

Three structural findings explain almost all of the list:

- **`latest.json` and the engine checksums have no signature of their own.** The Windows package is signed; the
  manifest is not. For Linux the manifest *is* the integrity root, which is why the code refuses any non-GitHub host
  (`Refuse::NotReleaseHost`) — correct, but it also makes a China mirror impossible until the manifest is signed.
- **The checksum-trust rule is "Plinth's pin or `api.github.com`", and mirrors are explicitly only byte carriers**
  (`ChecksumTrust::MirrorOnly` is never installed). A blocked `api.github.com` therefore blocks every engine update,
  even though the bytes themselves can be fetched through a mirror. The fix is not to trust mirrors; it is to ship a
  signed pin channel.
- **Mirror configuration is inconsistent.** Three separate lists exist conceptually: Hugging Face `endpoints` (UI,
  default `hf-mirror.com`), `modelscope_endpoints` (UI), and `github_mirrors` (settings file only, default
  `gh-proxy.com`). Pinned engine installs do not use `github_mirrors` at all; they use a compile-time constant.

---

## 2. App updater

### 2.1 How `latest.json` is fetched

**Windows / Tauri path** — `crates/plinth-desktop/src/real/updater.rs`

- `endpoint()` (line 41) → `used_endpoint()` (line 47): the `update_endpoint` setting wins; when it is empty the
  build-time address is used (`crates/plinth-desktop/src/release.rs`, `update_endpoint()` line 20 /
  `endpoint_for()` line 32), which is `PLINTH_CFG_UPDATE_ENDPOINT` or
  `https://github.com/<repo>/releases/latest/download/latest.json`.
- `build()` (line 78) parses the URL, requires `urlcheck::https_or_loopback_http()` (line 6 of
  `crates/plinth-desktop/src/real/urlcheck.rs`: `https` anywhere, plain `http` only to loopback), then builds
  `tauri_plugin_updater::Updater` with `endpoints(vec![url])`, a 20 s timeout, and the settings proxy when one is set
  (otherwise `no_proxy()` is deliberately **not** called, so the system proxy applies — issue #83).
- `check_inner()` (line 209) calls `updater.check()`; in `auto` mode a newer version is downloaded immediately,
  otherwise the user is notified.

**Linux path** — `crates/plinth-desktop/src/real/linuxupd.rs`

- `check()` (line 144) uses the same `updater::endpoint()` and the same HTTPS-or-loopback rule, then
  `check_inner()` (line 200) fetches the manifest itself with `reqwest` and caps it at 1 MiB. Redirects are limited to
  `https` (client at line 120). The manifest is parsed by `plinth_core::appupdate::parse_manifest()` (line 236).

At start, `lifecycle::after_start()` (`crates/plinth-desktop/src/real/lifecycle.rs` line 101) runs the check at most
once a day (line 121–123), after an 8 s delay, and logs a failure quietly. A pending Windows package is verified and
installed by `updater::install_pending()` (line 304).

### 2.2 Mirror / endpoint settings that exist

| Setting | Where | Effect |
|---|---|---|
| `update_endpoint` | Settings UI (Updates card), validated by `updater::validate_endpoint()` line 354 | The manifest address only. Any HTTPS host is accepted. There is no fallback list and no URL rewriting. |
| `PLINTH_UPDATE_ENDPOINT` | build time (`release-config.env`) | Same, as the default. |
| `proxy` | Settings UI | Applies to both updaters (`build()` line 96; Linux client line 120). |

Consequences:

- A mirror **can** serve `latest.json` on Windows today, but the setup URL inside the manifest points at
  `github.com/.../releases/download/...`, and the plugin downloads exactly that URL. The mirror must therefore serve a
  modified manifest whose `platforms["windows-x86_64"].url` points at itself. Nothing in Plinth does that rewrite, no
  mirror like that is documented, and no second endpoint is tried when the first fails.
- On Linux even that workaround is refused: `appupdate::plan()` (line 396) requires
  `is_release_asset_url()` (line 299), i.e. `https://github.com/<this repo>/releases/download/<tag>/<file>`.
  `Refuse::NotReleaseHost` is the answer for every other host, with an explicit test at line 700.

### 2.3 Signature, version and downgrade checks

- **Windows package**: minisign public key in `crates/plinth-desktop/tauri.conf.json` (`plugins.updater.pubkey`),
  `requireSignedVersion: true` (line 34). The plugin verifies the signature over the installer and binds the version in
  the signature's trusted comment to the announced version (`tauri-plugin-updater-2.14.1/src/updater.rs`
  `verify_signed_version()` ~line 1925). It also offers an update only when `release.version > current_version`
  (line 713–714), so a downgrade cannot be announced. `pending.bin` is verified again before install
  (`updater.rs` line 304 onward). The NSIS installer refuses a downgrade on top of that
  (`crates/plinth-desktop/installer/installer.nsi` line 380–408).
- **Manifest document**: **not signed.** A mirror can change `notes`, `pub_date` and the package URL. On Windows the
  code is still safe (the package signature and version binding hold); on Linux the manifest is the integrity root.
- **Linux package**: unsigned. `appupdate::verify_file()` (line 459) checks size and SHA-256 from the manifest; the
  trust comes from (a) HTTPS to the manifest address and (b) the `github.com` host gate on the package URL. This is
  documented honestly in `docs/linux-updates.md` §"Trust model, and its limits" (lines 37–56), including the sentence
  that whoever can serve a different manifest can also change the checksum.
- **Version gate (Linux)**: `appupdate::is_newer()` / `parse_version()` (lines 95–115) refuse `v`-prefixed versions,
  build metadata and inconsistent entry/manifest versions (`EntryVersion`, line 170).

### 2.4 Linux update flow (just merged, PR #133)

- `kind()` (line 50) detects AppImage (`APPDIR`/`APPIMAGE`) vs dpkg (`/usr/bin/plinth-desktop`) vs unmanaged.
- AppImage: stream to `.<name>.new` beside the running file, `verify_file()`, `chmod +x`, atomic rename over the running
  file, previous copy kept as `<name>.old` until the next successful start (`finish_start()`, line 465).
- `.deb`: download to the user's Downloads folder, verify, and show `sudo apt install ./<file>`; the app never elevates.
- **No resume**: `fetch()` (line 291) is one GET with no `Range` and no retry, and it refuses a body that is short or
  long. A dropped connection restarts the download from zero.
- Modes (`auto`/`remind`) are shared with the Windows card.

---

## 3. Model sources

### 3.1 The order that exists

- Hugging Face endpoints: `Settings::endpoints`, default `["https://hf-mirror.com", "https://huggingface.co"]`
  (`crates/plinth-runtime/src/settings.rs` line 22; the hub client repeats the same default in
  `crates/plinth-hub/src/client.rs` line 29). Ordered fallback, per-endpoint cooldown, token only to
  `https://huggingface.co` (`TokenOrigins`, `crates/plinth-core/src/origin.rs`).
- ModelScope bases: `Settings::modelscope_endpoints` (line 301), default empty; `modelscope.cn` is stood in when the
  chosen order names ModelScope (line 484 and `Settings::source_plan()` line 548).
- Order: `SourceOrder` (`crates/plinth-runtime/src/download/source.rs` line 86) — `HuggingFaceOnly` (default),
  `HuggingFaceFirst`, `ModelScopeFirst`, `ModelScopeOnly`. The UI exposes all four and shows the resulting plan
  (`crates/plinth-desktop/ui/js/screens/settings.js` lines 186–199).
- The downloader walks the plan (`DownloaderConfig::source_plan()`, `crates/plinth-runtime/src/download/mod.rs`
  line 119) and keeps bytes across a source switch; a file whose bytes fail the plan's SHA-256 is retried once from the
  next source and then quarantined.

### 3.2 What ModelScope support actually covers

Present (`crates/plinth-runtime/src/download/source.rs`):

- file listing: `modelscope_list_files()` line 281 — `GET {base}/api/v1/models/{owner}/{name}/repo/files?Revision=..&Recursive=true`,
  with `Path`, `Size`, `Sha256` per blob; `main` is listed as `master`;
- resolve URLs: `modelscope_resolve_url()` line 210;
- per-file lookup with the `X-Linked-Etag` fallback: `modelscope_lookup_file()` line 324;
- ordered lookup across sources: `lookup_file_in_sources()` line 377.

Absent:

- **Search.** No ModelScope search endpoint is implemented. `hubmap::search()`
  (`crates/plinth-desktop/src/real/hubmap.rs` line 446) asks `HfClient::list_models()` (`/api/models?...`), i.e.
  Hugging Face only.
- **Repo metadata / revision resolution.** `hubmap::probe_with_depth()` (line 411) uses
  `plinth_hub::probe::probe_pinned()` on the Hugging Face client; `parse_link()` (line 52) only accepts
  `huggingface.co` and `hf-mirror.com` URLs, so a `modelscope.cn/...` link is not even parsed as a repository.
- **Plan generation.** Every non-local plan needs a Hugging Face quick probe
  (`crates/plinth-desktop/src/real/prepare.rs` lines 112–120), because the plan's file list, sizes and SHA-256 come from
  Hugging Face. ModelScope is never the authority: "a mismatch against the fingerprint the plan (from Hugging Face)
  declared is still a mismatch, whoever served the bytes" (`source.rs` module docs).
- The release notes state the same limitation plainly: "The Hub search and probe still read Hugging Face …"
  (`docs/release-notes-0.1.7.md` line 51), and the roadmap keeps "more download sources" open
  (`docs/roadmap.md` lines 125–134).

### 3.3 Native packs and companions

- `.strata` / `.basalt` packs, the PLE table, the MTP draft layer and the vision projector are found from the
  Hugging Face tree listing and matched by `plinth_core::native::pack_role()`
  (`crates/plinth-desktop/src/real/native_hub.rs`, `candidate()` line 59; `inspect_strata()` line 51 reads the first
  8 bytes through the hub client). Companion digests come from Hugging Face.
- The plan tells the UI that a native pack is Hugging-Face-only: `prepare::source_fields(app, native = true)` returns
  `huggingface_only` and an empty plan (line 242), and `plan_native_hub()` uses that.
- **Inconsistency:** the actual native-pack download uses `DownloaderConfig::from_settings(&settings)`
  (`prepare.rs` line 554), so with `ModelScopeFirst`/`ModelScopeOnly` selected the downloader *will* try ModelScope for
  pack files, and the progress event will name it (`prepare.rs` line 550), even though the plan and the release notes
  say native packs stay on Hugging Face. Either the config must be forced to Hugging Face for native downloads, or the
  plan/notes must say ModelScope is tried.
- Integrity for packs: the Hub must resolve a commit and publish a size and SHA-256; `.basalt` files that are not the
  published pack are accepted only with those metadata and are marked unverified (the engine decides at load) —
  `native_hub.rs` lines 62–80.

---

## 4. Engine downloads and updates

### 4.1 Where each engine's files come from

| Engine | Install source today | Mirror on install | External dependencies | Checksum source |
|---|---|---|---|---|
| **llama.cpp** | Pinned release `b12971` (`crates/plinth-engines/src/llama_cpp/catalog.rs` lines 16–17), one zip per backend plus the CUDA runtime zip, tar.gz on Linux | **None** — `builds::install()` passes `urls: vec![a.url()]` (`crates/plinth-engines/src/llama_cpp/builds.rs` line 422) | CUDA runtime zip (same release) | Pinned size + SHA-256 in `catalog.rs` (`Asset`, line 20) |
| **Strata** | Pinned per-backend `tar.gz` from GitHub releases (`assets.rs`, `STRATA_PACKAGES`) | `gh-proxy.com` prefix for `github.com` URLs only (`assets.rs` line 29/37) | `strata-control` bundle (embedded CPython 3.12), plus `make_profile.py` from **raw.githubusercontent.com**, plus CUDA libraries | Pinned size + SHA-256 |
| **PolyStrata** | Pinned release zip from GitHub (`POLY_ENGINE*`) | `gh-proxy.com` for `github.com` only | control source zip from **codeload.github.com** (`POLY_CONTROL` line 290), CUDA runtime from **developer.download.nvidia.com** | Pinned size + SHA-256 |
| **Basalt** | Official release zip from GitHub (`BASALT_RELEASE`, line 357) | `gh-proxy.com` for `github.com` only | source zips from **codeload.github.com** (`BASALT_SOURCE` line 317, `BASALT_SOURCE_071` line 325), CUDA runtime from NVIDIA | Pinned size + SHA-256 |

Pinned installs fetch through `install::Ctx::fetch()` (`crates/plinth-engines/src/install.rs` line 404–407), which uses
`Asset::urls()` → the compile-time `MIRROR_PREFIX` (`assets.rs` line 29), **not** `Settings::github_mirrors`. Only
`PLINTH_NO_MIRROR` disables it. There is no way for a user to add a second mirror or replace `gh-proxy.com` for a
first install.

Attempts to fetch a `codeload.github.com` or `raw.githubusercontent.com` asset get **no mirror at all** — the mirror
rule is `self.url.starts_with("https://github.com/")` (`assets.rs` line 39). The test at line 477 asserts exactly that
for `POLY_CONTROL`, `BASALT_SOURCE`, `BASALT_SOURCE_071`, `STRATA_MAKE_PROFILE`, `CUDART_13_0`, `CUBLAS_13_3`.

### 4.2 Updates

- Check: `Updater::new(lib, &mirrors, proxy)` (`crates/plinth-engines/src/update/mod.rs` line 319) with
  `mirrors = Settings::github_mirrors` (`crates/plinth-desktop/src/real/engupd.rs` line 83;
  `crates/plinth-cli/src/engine_update.rs` line 95). `GithubClient::bases()` (`update/github.rs` line 156) tries
  `<mirror>/<official url>` for each mirror and then the official address; answers are cached for 24 h.
- Byte URL: `GithubClient::download_urls()` (line 163) prefixes mirrors in front of `https://github.com/...` only.
- **Checksum:** `ChecksumTrust` (`update/mod.rs` line 79); only `Pinned` and `GithubOfficial` are trusted
  (`is_trusted()`, line 94). `Updater::establish_trust()` (`update/apply.rs` line 447) asks
  `GithubClient::official_get()` (`update/github.rs` line 340) — which talks to `https://api.github.com` **only, no
  mirror, no cache** — and otherwise refuses the update (`UpdateUnverified`, line 509) or the CLI exits 6.
- Strata additionally needs the release's `strata-feed.json`, but it is only used after its digest matched what
  `api.github.com` publishes (`update/other.rs` line 232–243). PolyStrata and Basalt use the API digest of the asset.
- Mirror payloads that disagree with the API are rejected (`UpdateMirrorMismatch`,
  `crates/plinth-core/src/msg.rs` line 157; `update/apply.rs` line 466; `update/other.rs` line 420).
- Resume: engine downloads go through `RuntimeDownloader` → the runtime downloader, which is resumable
  (`Range` chunks, `.part.json`, endpoint switch keeps bytes) — `crates/plinth-runtime/src/download/mod.rs` lines 1–20
  and 745–800.
- After a successful install a `plinth-build-manifest.json` is written and verified on reuse
  (`crates/plinth-engines/src/build_manifest.rs`), so a switched-to existing build cannot be a hand-modified folder.

### 4.3 Is there a signed engine version + SHA-256 manifest?

No. There are:

- compile-time pins (`assets.rs`, `llama_cpp/catalog.rs`), which are as trusted as the app binary;
- `api.github.com` digests at runtime, verified by TLS to GitHub.

There is no signed, independently fetchable pin list. `plinth-build-manifest.json` is a **local** install record, not
an upstream authority. Strata's `strata-feed.json` claims to be signed upstream, but Plinth never verifies a signature
on it — it verifies the digest the GitHub API reports.

This is the exact point where "no VPN" and "no checksum from a mirror" collide.

> **0.1.8, P0-B:** the signed list now exists — `crates/plinth-engines/src/engine_manifest.rs` (a minisign-signed
> document of verified versions with each file's SHA-256 and size) and `docs/engine-manifest.md`. It is fetched through
> the mirrors like every other engine file and is the second source of a checksum after Plinth's own pins, ahead of
> `api.github.com`. Every engine asset, not only the `github.com` ones, is fetched through `github_mirrors` (see §4.1).

---

## 5. Network UX

> **0.1.8 update.** This section's findings were addressed by the P0-D change: a first-start reachability check, a
> per-source network check in Settings with a suggested order, the GitHub mirror list in Settings, and the manual
> paths when nothing answers. What it probes, what it suggests and what it never writes is in
> [`network-check.md`](network-check.md); the pictures and the limits of the proof are in
> `docs/evidence/network-ux-018/README.md`. The text below is the state of `a296942`, kept as written.

- **First start.** Onboarding is eight steps (`crates/plinth-desktop/ui/js/onboarding.js`); step 2 asks for a model
  from the catalog. There is no reachability check, no "which sources can this PC reach", and no offer to switch the
  order. The bundled catalog (`plinth-hub/data/catalog.json`, loaded by `hubmap::load_catalog()`) means browsing works
  offline, but preparing any non-local model still needs a live Hugging Face probe.
- **Per-source diagnostics.** None in the app. The failure text is one message:
  `msg.hub_unreachable` — "Both hf-mirror.com and huggingface.co failed. Check your network, or set a proxy" — which
  does not mention ModelScope, the engine mirrors, or the update source. `hubmap::offline_error()` (line 442) only
  recognises that one code to decide a catalog fallback.
- **Manual priority.** The HF endpoints, ModelScope bases and source order are editable in Settings and validated
  (`crates/plinth-desktop/src/real/settings.rs` lines 146–180, 232–234). `github_mirrors` is **not** in the settings
  view (`settings::get()` lines 79–85 do not include it) and is not accepted by `settings::patch()`; it can only be
  edited in `settings.json` by hand. The Settings screen therefore shows engine mirrors implicitly and cannot change
  them.
- **Offline import / manual paths that exist**: `library_import_folder` (`crates/plinth-desktop/src/real/cmds.rs`
  line 133; UI import on the models screen and in onboarding), `plinth library import`, `plinth engine import`
  (a build the user obtained elsewhere, never online). There is no in-app "install Plinth from a file I downloaded"
  flow: on Windows the user can run the NSIS setup manually (which refuses a downgrade); on Linux they can install the
  `.deb`/AppImage manually. Neither is documented as the offline update path.
- **Diagnostics bundle** (`crates/plinth-desktop/src/real/diag.rs`) records configured endpoints (redacted) but not
  reachability results.

---

## 6. Security constraints — where a mirror needs verification, and what cannot be relaxed

### 6.1 Cannot be relaxed

| Rule | Where | Why |
|---|---|---|
| Windows package must verify against the committed minisign key, and the signed version must equal the announced version | `tauri.conf.json` lines 31–36; plugin `verify_signed_version()` | Otherwise a mirror can install arbitrary code. Keep. |
| Only a version newer than the running one is offered; the NSIS installer refuses a downgrade | plugin `release.version > current_version`; `installer.nsi` line 380–408 | Keeps replay of an older signed package from being an "update". |
| Linux package must match the manifest's size and SHA-256 | `appupdate::verify_file()` line 459; `refuse` paths in `linuxupd::download_inner()` | This is the only check on an unsigned package. |
| Linux package SHA-256 must itself come from a trusted channel | `appupdate::plan()` + `is_release_asset_url()` line 299; `docs/linux-updates.md` lines 37–56 | Today "trusted" == HTTPS to GitHub. A mirror may only be allowed once the manifest is verifiable. |
| Engine builds install only from a Plinth pin or an `api.github.com` digest; a mirror-only checksum is refused | `ChecksumTrust::is_trusted()` line 94; `establish_trust()` line 447; `docs/release-plan.md` item 3 | A mirror that serves a forged build can serve a matching checksum. |
| Every pinned asset carries a size and SHA-256; downloads without a pin are refused | `Asset` (`assets.rs` line 20), `AssetRequest::validate()` (`crates/plinth-runtime/src/download/mod.rs` line 255) | Same reason. |
| Model bytes are stored only when they match the plan's SHA-256; mismatch is quarantined | `crates/plinth-runtime/src/download/mod.rs` module docs and hash path; `docs/release-notes-0.1.7.md` | ModelScope is never allowed to be the authority for a Hugging Face plan. |
| Tokens go only to their own registry origin, per request and per redirect hop | `plinth_core::origin::TokenOrigins`; `SECURITY.md` | A mirror must never see a token. |
| Update endpoints are HTTPS, or HTTP to loopback only | `urlcheck::https_or_loopback_http()` | Prevents plain-HTTP substitution. |

### 6.2 Where a mirror needs a check added

- **Windows app update through a mirror**: the package signature already covers the bytes and the version. What is not
  covered is the rest of the manifest (notes, URL). Acceptable; document it. No relaxation needed — but the URL rewrite
  has to be explicit and host-restricted (only `github.com/<this repo>/releases/...` may be rewritten).
- **Linux app update through a mirror**: needs a signature over `latest.json` (minisign with a key committed in the
  app, ideally a separate key from the updater key), verified **before** `parse_manifest()`. Then the SHA-256 inside
  becomes trustworthy whoever served it, and `is_release_asset_url()` can accept a configured mirror origin while
  keeping the file-name and scheme rules. Without that signature, allowing a mirror for Linux is a real
  remote-code-execution regression.
- **Engine update through a mirror without `api.github.com`**: needs a signed pin document (release asset of Plinth:
  engine, release tag, asset name, size, SHA-256), verified with a committed public key, feeding
  `ChecksumTrust::Pinned`. Mirrors may then serve both the pin document and the bytes; a mirror that changes either is
  caught by the signature and the hash. Without that document, the only alternative is to trust mirror-provided
  digests, which is exactly what the current rule forbids.
- **Model downloads from ModelScope in a Hugging-Face-blocked network**: the plan currently needs a Hugging Face
  digest. Two defensible options, both a policy decision for the owner, not an implementation detail:
  1. accept ModelScope's listing SHA-256 as an independent authority (documented, per-source trust statement), or
  2. keep Hugging Face as the only authority and accept that `ModelScope only` can never plan a model — i.e. remove
     that option from the UI or label it as byte-only.
  Option 1 is the only one that satisfies the owner's spec; it narrows "the plan is the authority" to "each registry's
  own listing is the authority for its own bytes", which is a change to a documented security property and needs
  explicit sign-off.

---

## 7. Prioritized gap list

### P0 — app update (Plinth itself)

| # | Gap | Evidence | Notes |
|---|---|---|---|
| A1 | The Windows package URL comes from the manifest verbatim; no mirror rewrite and no fallback endpoint, so a China user must find or run a mirror that rewrites `latest.json` | `updater::build()` line 78 (`endpoints(vec![url])`), `updater::download()` line 241 (`u.download_url`) | The signature still protects code; the gap is product and operations. `build()` could pass several manifest endpoints, but the package URL still needs a rewrite. |
| A2 | `latest.json` has no signature; on Linux that makes a mirror impossible and on Windows the notes/URL are unauthenticated | `linuxupd::check_inner()` line 200; `appupdate::plan()` line 396; `make-latest-json.mjs` | The single biggest Linux blocker. Signing the manifest is the smallest change that unblocks both platforms. |
| A3 | Linux package host gate refuses every mirror by design | `appupdate::is_release_asset_url()` line 299; test line 700; `docs/linux-updates.md` lines 41–46 | Must not be relaxed before A2. |
| A4 | Linux update download has no resume and no retry; a China link that drops near the end starts over | `linuxupd::fetch()` line 291 | The Windows path buffers the whole installer in memory, so it also has no resume (plugin `download()`). |
| A5 | One update source only; a failed manifest fetch is the whole check | `updater::build()` line 78; `linuxupd::check_inner()` line 200 | The plugin accepts several endpoints; `settings.json` has no list. |
| A6 | The updater's failure text does not distinguish "blocked" from "rate limited" from "bad address" | `plain_err()` line 61; `Code::AppUpdateUnreachable` | Hard to support a China user with. |

### P0 — models

| # | Gap | Evidence | Notes |
|---|---|---|---|
| M1 | No ModelScope search/discovery, so "ModelScope only" cannot find anything | `hubmap::search()` line 446 (`client.list_models`); no ModelScope equivalent in `download/source.rs` | Blocks the first journey in the spec. |
| M2 | No ModelScope repo metadata, revision resolution, probe or plan | `hubmap::probe_with_depth()` line 411; `parse_link()` line 52; `prepare::plan()` lines 112–120 | Even a known repo id cannot be prepared without Hugging Face. |
| M3 | No explicit ModelScope repo address/URL input | `hubmap::parse_link()` line 52 (hosts limited to `huggingface.co`, `hf-mirror.com`); `plinth-desktop/src/catalog.rs::parse_repo()` line 312 same | Pasting a `modelscope.cn` link is not recognised. |
| M4 | Native packs, PLE, MTP and vision companions have no ModelScope path, and the plan says they are HF-only while the downloader may still try ModelScope | `native_hub::candidate()` line 59; `prepare::source_fields(native=true)` line 242; download at `prepare.rs` line 554 | Contradiction to fix either way; and without Hugging Face there is no pack/companion discovery at all. |
| M5 | ModelScope's own SHA-256 can never satisfy the plan, so `ModelScope only` is unusable even for a file | `download/mod.rs` plan-hash rule; `source.rs` docs "never becomes the authority" | Policy decision (see §6.2). |
| M6 | The hf-mirror default is the only HF fallback; nothing detects a dead or throttled mirror before a plan fails | `settings.rs` line 22; `client.rs` cooldown (line 51 onward) | Works until hf-mirror.com is down; no user-visible diagnosis. |

### P0 — engines

| # | Gap | Evidence | Notes |
|---|---|---|---|
| E1 | llama.cpp **first install** has no mirror at all | `llama_cpp/builds.rs` line 422 (`urls: vec![a.url()]`) vs the update path at `update/apply.rs` line 263 | One-line-class fix with no trust change (the pin still verifies). |
| E2 | Pinned installs ignore `Settings::github_mirrors` and use the hardcoded `gh-proxy.com` | `assets.rs` line 29/37; `install.rs::Ctx::fetch()` line 404; `engupd.rs` line 83 uses the setting but install does not | A user cannot replace a dead mirror for a first install. |
| E3 | `codeload.github.com` and `raw.githubusercontent.com` assets get no mirror: PolyStrata control, Basalt source/converter, Strata `make_profile.py` | `assets.rs` lines 189, 290, 317, 325; mirror rule line 39; test line 477 | `raw.githubusercontent.com` is the most reliably blocked of the set. Strata's control bundle cannot be completed without it. |
| E4 | Engine **updates** need `api.github.com` for the checksum; without it every new build is "can't verify" | `ChecksumTrust::is_trusted()` line 94; `official_get()` `github.rs` line 340; `establish_trust()` `apply.rs` line 447 | The owner's rule ("pin or api.github.com") has no path for a blocked network. Needs a signed pin document. |
| E5 | No signed, fetchable engine version+SHA-256 manifest; only compile-time pins and runtime API digests | `assets.rs`; `llama_cpp/catalog.rs`; `build_manifest.rs` is local only | The missing piece that would satisfy E4 without relaxing anything. |
| E6 | NVIDIA CUDA runtime files have no mirror; they are needed by PolyStrata, Basalt and llama.cpp CUDA | `assets.rs` lines 298, 305, 341, 348; `llama_cpp/catalog.rs` `*_RT` assets | Usually reachable but slow; needs measurement. |

### P1 — network UX

| # | Gap | Evidence | Notes |
|---|---|---|---|
| U1 | No reachability check on first start and no "test these sources" button | `onboarding.js`; `settings.js` lines 186–199 | The user learns a source is dead only when a plan or check fails. |
| U2 | `github_mirrors` is invisible and uneditable in the app | `settings::get()` lines 79–85; `settings::patch()` has no case for it | Engine mirrors are effectively a hidden `settings.json` feature. |
| U3 | One failure message covers all sources, does not name ModelScope or the update source, and offers no next step beyond "proxy" | `msg.hub_unreachable`; `hubmap::offline_error()` line 442 | Per-source diagnostics and a next action are missing. |
| U4 | No documented offline app-update path and no in-app local-installer flow | Windows: NSIS run by hand; Linux: `.deb`/AppImage by hand | Engine and model offline imports exist (`engine import`, `library import`); the app itself has none. |
| U5 | Native-pack plan/UI claims Hugging Face only while the downloader may use ModelScope | M4 | User-visible inconsistency in the source line on the prepare page. |
| U6 | Failure of the daily update check is one log line; no badge state for "could not check" | `lifecycle.rs` lines 121–126; `updater::check()` line 184 | A China user may believe they are up to date when the check never reached GitHub. |

---

## 8. Proposed phased plan (smallest safe first PRs)

Every step below keeps the §6.1 rules intact. Nothing in this plan trusts a mirror with a hash it cannot be checked
against.

**Phase 0 — this document.** No code.

**Phase 1 — make the app update reachable (P0 app).**

- *1a (Windows, smallest).* Add an ordered list of **package mirrors** (default empty, or a documented mirror). Fetch
  `latest.json` from the existing endpoint, then construct the update from the manifest with the Windows asset URL
  rewritten to `<mirror>/<official url>` when — and only when — the official URL is
  `https://github.com/<this repo>/releases/download/...`. Reuse the plugin's `restore_update()` / `verify()` so the
  signature path is byte-for-byte the same. Keep `requireSignedVersion`, the "newer only" gate and the pending-install
  re-verification untouched. Tests: a mirror URL is built only for this repo's assets; a foreign host is refused; a
  flipped byte still fails.
- *1b (Linux).* Sign `latest.json` (detached minisign signature published beside it, or a `signature` field; verify
  with a key committed in the app before `parse_manifest()`), extend `make-latest-json.mjs` to emit it, then allow
  `is_release_asset_url()` to accept a configured mirror origin while keeping scheme, repo, tag and file-name rules and
  the SHA-256/size check. Until 1b ships, Linux mirrors stay refused — that is the correct behaviour, not a bug.
- *1c.* Pass several manifest endpoints (the plugin supports an ordered list; Linux loops) and report per-endpoint
  failure in the card.

**Phase 2 — make engine installs and updates reachable (P0 engines).**

- *2a (highest value, no trust change).* One PR:
  - make `llama.cpp` pinned install use the same ordered mirror list as the update path
    (`builds.rs` line 422 → `GithubClient`-style URL list);
  - replace the compile-time `MIRROR_PREFIX` with `Settings::github_mirrors` for pinned installs
    (`install.rs::Ctx::fetch()`), keeping `PLINTH_NO_MIRROR`;
  - mirror `codeload.github.com` and `raw.githubusercontent.com` assets too (the same `<mirror>/<official url>` shape
    works for gh-proxy), and expose the list in Settings (U2);
  - leave every pinned size/SHA-256 check as it is. A mirror that serves different bytes fails the pin.
  This alone makes first installs of all four engines possible behind a working GitHub proxy.
- *2b.* Publish a signed **engine pin document** per release (engine, release tag, asset names, sizes, SHA-256),
  signed with a dedicated minisign key whose public key ships in the app. Fetch it through the mirror list, verify the
  signature, and feed the contents into `ChecksumTrust::Pinned` ahead of `api.github.com`. Then updates work with no
  `api.github.com` at all, and a forged mirror is caught by the signature. Do llama.cpp first, then Strata (its feed's
  digest can be pinned the same way), then PolyStrata and Basalt.
- *2c.* Add mirror entries for the NVIDIA CUDA runtime files if measurement shows they need one.

**Phase 3 — make model discovery reachable (P0 models).**

- *3a.* ModelScope repo metadata + file listing + revision resolution behind the existing source order, for an
  explicitly entered repo id first (no search yet): probe/plan from ModelScope's listing, with the trust-policy
  decision of §6.2 made explicitly in the PR description and the release notes.
- *3b.* ModelScope GGUF search/discovery (endpoint to be probed; see §9) feeding the same cards.
- *3c.* Accept `modelscope.cn` repo URLs in `parse_link()` and the paste field; add ModelScope discovery for native
  packs and their PLE/MTP/vision companions; fix the `source_fields(native=true)` contradiction (M4/U5).

**Phase 4 — UX (P1).**

- First-start reachability check across the configured sources (one HEAD per source, in parallel, short timeout), with
  a per-source result and a one-click switch to an order that works; the same check as buttons in Settings.
- Per-source failure lines on the prepare page and in the update cards, naming ModelScope and the update/engine
  sources.
- A documented offline app-update path (download the installer through any mirror, show the expected SHA-256, verify
  a file the user picked) and a "could not check" badge state.
- Resume for the Linux update download.

Sequencing note: 1a/2a are independent and safe; 1b and 2b are the two "trust boundary" changes and should be
reviewed one at a time; 3a is the one product decision that needs the owner's explicit agreement before code.

---

## 9. Claims that need real testing in a blocked-network environment

None of the following can be settled by reading code. Each is stated with the test that would settle it.

1. **`hf-mirror.com` serves the endpoints Plinth uses**: `/api/models?...` search, `/api/models/{repo}/tree/...`,
   `paths-info`, and GGUF range reads, from a China mainland line without a proxy, at a usable rate. If it does not,
   model discovery is P0-broken today, before any 0.1.8 change.
2. **`modelscope.cn` from the same line**: the `repo/files` listing, the `resolve` 302 to the CDN, the CDN's `Range`
   (206 with `Content-Range`), and the `X-Linked-Etag` fallback. Also whether a ModelScope search endpoint exists and
   is stable (needed for 3b).
3. **`api.github.com`**: whether it is reachable at all, whether it is rate-limited, and whether a user's own
   `GITHUB_TOKEN` changes the answer. This decides how urgent 2b is.
4. **`codeload.github.com` and `raw.githubusercontent.com`**: whether they are reachable, and whether the common
   prefix proxies (gh-proxy.com and any configured mirror) serve those hosts byte-identically, with and without
   `Range`. This decides whether E3 is a code change or only a configuration change.
5. **`github.com` release assets**: whether `gh-proxy.com` serves the llama.cpp/Strata/PolyStrata/Basalt zips at the
   pinned size, and whether it honours `Range` (resume).
6. **Windows app update through a mirror-rewritten `latest.json`**: end to end on a real install — the plugin accepts
   the rewritten URL, the signature verifies, `requireSignedVersion` matches, the NSIS setup installs and the new
   version starts. Also: what the plugin does with a mirror that redirects, and with a mirror that is slow.
7. **Linux app update from a mirror** after 1b: the signature verifies, `plan()` accepts the mirror origin, the
   SHA-256/size check runs, the AppImage rename succeeds, and `finish_start()` removes the `.old` copy. This must be
   tested on a real hosted asset, not a fake server (`docs/linux-updates.md` lines 118–124 already list the analogous
   untested items).
8. **First install of each engine behind the mirror list** after 2a, including the `strata-control` + `make_profile.py`
   pair, the PolyStrata `codeload` control zip, the Basalt converter zip, and the NVIDIA runtime files. Sizes and
   SHA-256 must match the pins.
9. **An engine update with no `api.github.com`** after 2b: the signed pin document verifies, the build installs, the
   start-up test passes, and the old build is still usable for rollback.
10. **Offline behaviour**: a machine with no route at all — that the first start does not hang, that browsing the
    bundled catalog still works, that `library import` and `engine import` work, and that the daily update check
    fails quietly without a user-visible error storm.
11. **Token safety through mirrors**: with both tokens set, that no configured mirror or ModelScope base ever receives
    an `Authorization` header (unit tests cover the rule; a real mirror run should confirm the wire).
12. **`gh-proxy.com` availability and policy**: it is a single third-party host hardcoded in the build. Its uptime,
    its willingness to serve `codeload`/`raw` URLs, and its terms matter for a shipped product.

---

## 10. File and function index

| Area | File : symbol (line) |
|---|---|
| Update endpoint choice | `crates/plinth-desktop/src/real/updater.rs` : `endpoint()` 41, `used_endpoint()` 47, `build()` 78, `validate_endpoint()` 354 |
| Windows update check/download/install | same : `check()` 184, `check_inner()` 209, `download()` 241, `install_pending()` 304 |
| Address rules | `crates/plinth-desktop/src/real/urlcheck.rs` : `https_or_loopback_http()` 6 |
| Build-time release config | `crates/plinth-desktop/src/release.rs` : `update_endpoint()` 20, `endpoint_for()` 32 |
| Update key and modes | `crates/plinth-desktop/tauri.conf.json` 31–36; `installer/installer.nsi` 380–408 |
| Manifest model, version gate, host gate, verify | `crates/plinth-core/src/appupdate.rs` : `parse_manifest()` 236, `is_release_asset_url()` 299, `plan()` 396, `verify_file()` 459 |
| Linux update flow | `crates/plinth-desktop/src/real/linuxupd.rs` : `kind()` 50, `client()` 120, `check()` 144, `check_inner()` 200, `download()` 271, `fetch()` 291 |
| Update timing | `crates/plinth-desktop/src/real/lifecycle.rs` : `after_start()` 101 |
| Source order + plan | `crates/plinth-runtime/src/settings.rs` : `DEFAULT_ENDPOINTS` 22, `DEFAULT_GITHUB_MIRRORS` 24, fields 290/301/305, `source_plan()` 548 |
| HF defaults / client | `crates/plinth-hub/src/client.rs` : `DEFAULT_ENDPOINTS` 29, `HubConfig` 51, `list_models()` 435 |
| ModelScope file access | `crates/plinth-runtime/src/download/source.rs` : `SourceOrder` 86, `modelscope_resolve_url()` 210, `modelscope_list_files()` 281, `modelscope_lookup_file()` 324, `lookup_file_in_sources()` 377 |
| Downloader plan/resume | `crates/plinth-runtime/src/download/mod.rs` : `DownloaderConfig::source_plan()` 119, asset URLs 241–300, resume 745–800 |
| Discovery/probe/search | `crates/plinth-desktop/src/real/hubmap.rs` : `parse_link()` 52, `probe_with_depth()` 411, `search()` 446, `starters()` 568, `refresh_catalog()` 622 |
| Native packs | `crates/plinth-desktop/src/real/native_hub.rs` : `inspect_strata()` 51, `candidate()` 59 |
| Plan source fields | `crates/plinth-desktop/src/real/prepare.rs` : `source_fields()` 242, download 554, progress source 550 |
| Pinned engine assets | `crates/plinth-engines/src/assets.rs` : `Asset::urls()` 43 (0.1.8: every host through `crates/plinth-engines/src/mirrors.rs`), `STRATA_MAKE_PROFILE` 189, `POLY_CONTROL` 290, `BASALT_SOURCE` 317, `BASALT_SOURCE_071` 325 |
| Signed engine list | `crates/plinth-engines/src/engine_manifest.rs`, `crates/plinth-engines/src/update/trust.rs`; `docs/engine-manifest.md`; `scripts/engine-manifest.mjs` |
| Pinned engine install | `crates/plinth-engines/src/install.rs` : `plan_install()` 268, `Ctx::fetch()` 404, `install_component()` 535 |
| llama.cpp pins/install | `crates/plinth-engines/src/llama_cpp/catalog.rs` 16–17 and `Asset` 20; `crates/plinth-engines/src/llama_cpp/builds.rs` 422 |
| Update trust | `crates/plinth-engines/src/update/mod.rs` : `ChecksumTrust` 79, `is_trusted()` 94, `Updater::new()` 319, `pinned_asset()` 811, `apply_pin()` 825 |
| GitHub client | `crates/plinth-engines/src/update/github.rs` : `DEFAULT_API` 29, `bases()` 156, `download_urls()` 163, `official_get()` 340 |
| Update download/verify | `crates/plinth-engines/src/update/apply.rs` : 263, `establish_trust()` 447, 458–477 |
| Strata feed / other engines | `crates/plinth-engines/src/update/other.rs` : docs 8–10, `strata_feed()` 232 |
| Install record | `crates/plinth-engines/src/build_manifest.rs` |
| Settings surface | `crates/plinth-desktop/src/real/settings.rs` : `get()` 79–85, `patch()` 130–240 |
| Settings UI | `crates/plinth-desktop/ui/js/screens/settings.js` 186–199; `crates/plinth-desktop/ui/js/updatesrc.js` |
| Engine mirror use (app/CLI) | `crates/plinth-desktop/src/real/engupd.rs` 83; `crates/plinth-cli/src/engine_update.rs` 95 |
| Docs that state the current limits | `docs/linux-updates.md` 37–56 and 118–124; `docs/release-notes-0.1.7.md` 46–51; `docs/roadmap.md` 125–134; `docs/release-plan.md` item 3 |
