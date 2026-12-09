# Plinth roadmap and version document

This is the one document that says what has shipped, what the next version is meant to contain, and what
was deferred. The release notes of a version say what its installer does; this page keeps the line between
versions visible, so work that slips does not quietly disappear.

**Policy:** after every release, add that version here with its release-notes link and write the next
version's scope at the top of "Planned". A deferred item moves to "Backlog" with the reason it waits; it is
not deleted.

- Current main: after 0.1.2 (`949cee6`)
- Next version: **0.1.5** (planned)
- Release notes: [0.1.0](release-notes-0.1.0.md) · [0.1.1](release-notes-0.1.1.md) · [0.1.2](release-notes-0.1.2.md)

## Shipped

### 0.1.0 — [release notes](release-notes-0.1.0.md)

The first public release, Windows x64, per-user install.

- The desktop app and `plinth.exe`: find a model on Hugging Face, judge whether this PC can run it (file
  headers only, no download), download it, start it, and serve it at the fixed `http://127.0.0.1:17870/v1`.
- First-run tutorial, a browser-free UI in Simplified Chinese and English, the live monitor, remote access
  off by default, and feedback with a redacted diagnostics bundle.
- Four engines: llama.cpp, Strata, PolyStrata and Basalt (Qwen4-35B-A3B verified on one NVIDIA PC), with
  one-click engine updates and an automatic start-up test that falls back to the old build.
- App self-update, migration from the 0.3.x prototype, third-party notices, and the static website.

### 0.1.1 — [release notes](release-notes-0.1.1.md)

- Models whose files stay on another volume import in place and run (no hard-link hang).
- Pictures: the Strata GGUF route and PolyStrata can hand images to the engine; a Strata native pack reads
  images on NVIDIA when both the engine and the control say they can (never by version number); Basalt
  conversion can fold the vision tower into a pack.
- MTP tiers are identified by content, not only by file name and size; the old MTP weights can be upgraded
  in place, and MTP upgrades find models imported from another disk.
- Strata control and engine 0.1.77 (AMD stays 0.1.76), Basalt native-pack hints on the model card, lock
  folder cleanup, dialogs that fit at any display scaling, and notifications that name Plinth.

### 0.1.2 — [release notes](release-notes-0.1.2.md)

- Strata engine packs unpack again: every member of the concatenated multi-member gzip is read, and the
  space check adds all members up.
- The installer updates or repairs in place; a newer installation is refused by the setup (exit code 1 in
  silent and passive modes), and the Chinese page shows real versions instead of a `[VERSION]` placeholder.
- The window follows the display scaling: the first size and the minimum come from the work area, and the
  Continue-download dialog keeps its buttons on screen while its body scrolls.
- A local folder whose name has a space is a model again, and an imported `.basalt` pack is a model; the
  update card says what changed; the Settings cards fill both columns; the update smoke test and CLI hints
  read a model imported from another volume.

## Planned

### 0.1.5

Platform adaptation (Linux) plus a set of system-level improvements. Scope agreed with the owner. Statuses are as of this document's commit; "in review" means an open pull
request with the required check green, not merged.

This version also carries the community/user feedback fixes #68–#74, #76, #78, #79 and #81.

- **#42 — grouped import.** A parent folder imports as the models it holds, one tick each, instead of one
  `local/<folder>` model; split shards and the mmproj stay with their model. The CLI gets `--all` /
  `--only` / `--json`. *In review (PR #42, check green).*
- **#47 — remove a model.** Every model in Assets gets a remove action, with what goes, what stays and how
  much disk really comes back; optional "also send the source files to the Recycle Bin" (off by default,
  second confirmation, never a permanent delete). The CLI gets `plinth library remove`. *In review (PR #47,
  check green).*
- **#55 — engine folders.** Add a folder and Plinth lists the llama.cpp, Strata, PolyStrata and Basalt
  builds already on this PC; "Use this build" links it in, runs the same start-up test an update runs, and
  makes it active only if the test passes. Nothing in the user's folder is moved, copied or changed.
  *In review (PR #55, check green).*
- **#53 — context length as a number.** Keep the slider and add a numeric field bound to the same value,
  clamped to the engine/model limits, in run settings and saved parameter profiles. *Planned; no PR yet.*
- **#51 — native packs from Hugging Face links.** A pinned HF link to a Strata or Basalt native pack
  imports as a model, with its PLE table and tokenizer companions beside it. *Merged as `f851133`; no work
  of its own is left, and 0.1.5's release notes cover it.*
- **Quality bundle (PR #57).** The six non-blocking review notes from PR #51: a malformed pack entry
  skips instead of panicking; the PLE file names are single-sourced from the engine side; the disk budget
  does not follow junctions; `strip_prefix` returns a real error; the non-LFS tokenizer acceptance is
  documented; the prepare watchdog overlaps the engine's own watcher.
- **Install-proof assertions and this document (PR #58).** The rc3/rc4 install proofs assert the whole
  `Plinth/test-*` prefix is empty, and this roadmap is added.
- **Linux (x86_64) — P0 platform decoupling + P1 first Linux build (item 213).** The Rust crates build
  and their library unit tests run on Linux (`ubuntu-latest` CI), with every Windows-only integration
  point behind a platform seam: credentials (a user-only file store in P0), the Recycle Bin (the
  freedesktop trash), the process supervisor (a process group in place of the Job Object; conversion
  memory limits fail loudly until P1), hardware detection (`/proc` + `statvfs` + `nvidia-smi`), and no
  hard-error dialogs on Unix. Windows behaviour and its tests are unchanged. P1 then adds the first
  Linux build: the desktop packaging, the engine catalogs' Linux packages, the AMD/Intel GPU probe
  and the conversion limits. *In review; a 0.1.5 release blocker.*

#### 0.1.5 acceptance checklist

- The required check `cargo test (lib unit tests)` is green on every PR; the changed crates' unit tests are
  run by hand with the commands in the PR.
- Installer proof on an empty profile, and an in-place 0.1.2 → 0.1.5 upgrade keeping models and settings.
- Grouped import, remove model (including the Recycle Bin path in a throw-away folder) and engine folders
  each pass their own proof scripts.
- The window proof at **100%, 125%, 150%, 175% and 200%** display scaling. Today it covers 100/150/200;
  125 and 175 are **pending**, because changing the desktop scale needs a Windows setting change (and a
  sign-out on some machines), not an API call that can be restored safely from a test. Record the result
  for each scale when the machine is set to it.
- The install proofs leave no credential under their own `Plinth/test-*` prefix (asserted, not just the HF
  token).
- Release notes for 0.1.5 in English and Chinese, and the site download moved to the new installer.
- Linux x86_64 installs, starts an engine (at least llama.cpp CUDA), and runs one real inference.
  Verified on a Linux machine, not only in CI.

## Backlog (deferred; must not be forgotten)

- **Basalt capability probing instead of version comparison** (Claude酱 item 189). Today Plinth decides
  which down-expert pairs a Basalt build can read from the version (`requant::TABLE_V07`), and assumes the
  table for later v0.7 builds. The goal is to ask the build itself — the way Strata capability probing
  replaced version checks in #33/#37 — and refuse only what it really cannot read. **Wait until the Basalt
  format is stable**; the table is still the safer answer while packs are tied to the build that made them.
- **Progress while the engine start-up test runs** (#55): the button says the test is running (it can take
  a minute on a real build) but there is no progress indicator. Left out of #55 deliberately.
- **Pair table for later Basalt builds** (release-readiness, RC5.4): the v0.7.0/v0.7.1 pair table is reused
  for any later v0.7 build. Re-read it (or replace it with the capability probe above) when a new Basalt
  build ships.
- **Misleading log line after a successful automatic update** (build-record rc4/rc5): the first start after
  the update logs "An earlier start already tried to install this update without success…" although the
  update worked. Wording only; not changed.
- **Download speed limit** is not supported yet (0.1.0 known limits); Settings says so.
- **Remote-access firewall elevation** was verified only up to the UAC confirmation dialog.
- **Platform coverage**: AMD (HIP), Intel Arc (SYCL) and Pascal (CUDA 12) engine packs are verified for
  download, checksum and unpack only, not run on the matching cards; PolyStrata has no desktop run at its
  real free-RAM floor; llama.cpp's Vulkan build was never run; the English installer pages were checked on
  a forced-English build, not on an English Windows.
- **Basalt temperature-0 determinism**: whether the same settings give the same answer with the MTP draft
  model on and off could not be shown on the test PC (the engine differs between fresh starts on its own).
- **More download sources and external downloaders** (#80): ModelScope / domestic mirrors and external
  downloaders (Thunder/迅雷 needs a compliance review first). Not in 0.1.5. The low-cost "export / copy the
  download link" entry point is noted for evaluation in the next version.

## Known limitations

- **Downgrades are only refused from 0.1.2 on.** The 0.1.0 and 0.1.1 setups still replace a newer
  installation, because the refusal lives in the setup itself and an old package cannot be changed
  retroactively. 0.1.2 and later refuse and change nothing. The fix cannot be backported to shipped
  installers.
- **Release notes are bilingual.** Every `docs/release-notes-<version>.md` carries an English section and a
  Chinese section with the same facts (download, SHA-256, what changed, verified, not verified/known
  limits). A fact added to one language goes into the other in the same change; the site's download card
  points at the same installer.
- 0.1.0–0.1.2 are Windows x64 only; 0.1.5 adds Linux. No macOS build yet. The installer is not
  Authenticode-signed, so SmartScreen warns on first run; the update signature is separate and is in place.
- Verification is one PC (RTX 5070 Ti 16 GB, 32 GB RAM) and a small set of model files. The interface marks
  estimates as estimates.
