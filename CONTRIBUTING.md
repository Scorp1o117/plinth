# Contributing to Plinth

Plinth is a one-person project, but patches are welcome. Keep changes small, explain what you
verified, and say what you could not verify. `main` is pull-request only, so nothing lands
without review.

Risk-based review levels, merge readiness, issue handling and release windows are in
[docs/maintenance-cadence.md](docs/maintenance-cadence.md).

## Requirements

- **Windows 10 or 11, x64.** There is no macOS or Linux build, and the code is Windows-only.
- **Rust 1.85 or newer** — the `rust-version` the workspace declares — with the MSVC toolchain
  (`x86_64-pc-windows-msvc`), the Visual Studio Build Tools and the Windows SDK.
- **The project-local MSVC and SDK, if you build with the maintainers' portable toolchain**
  instead of a normal Rust install: dot-source `scripts\msvc-env.ps1` in the PowerShell session
  before you build the desktop crate (`. .\scripts\msvc-env.ps1`). It points the linker at the
  local MSVC and SDK and keeps cargo and rustup out of the system folders. It is not part of the
  repository — it expects a toolchain that already exists on the machine — so a normal Rust and
  Build Tools install needs none of it.
- **If `cargo` is not on your PATH, use the wrapper:** `scripts\cargo.cmd` (with `scripts\cargo.ps1` behind it) does the same setup as `scripts\msvc-env.ps1` and forwards every argument, so `scripts\cargo.cmd test -p plinth-runtime --lib` works from cmd, PowerShell, bash or an agent's shell without dot-sourcing anything. It is the same cargo, one command longer.
- **Node.js only for the UI checks** and the proof scripts under `crates/plinth-desktop`. No
  `npm install`, no bundler, no front-end framework: the interface is plain HTML, CSS and ES
  modules in `crates/plinth-desktop/ui`.

## The flow

1. Fork the repository, or branch from `main` in your clone: `git switch -c fix/thing main`.
2. Make **one self-contained change**. Two unrelated fixes are two pull requests; that is what
   makes a squash merge readable.
3. Open a pull request against `main`. Direct pushes to `main` are rejected: it takes pull
   requests only, with linear history and no force push. Keep `main` out of your branch — no
   merge commits — or the history stops being linear.
4. The merge is a **squash** (a rebase merge is also allowed). The head branch is deleted on
   merge, so do not expect to reuse it. Write the pull request title as the commit message you
   want on `main`, because a squash takes the title.
5. Fill in the pull request template. The four sections exist so a reviewer knows what you ran
   and what you did not.

## Tests

Run the tests of what you changed, and paste the commands and the result counts into the pull
request:

```powershell
cargo test -p plinth-core     --lib      # content store, manifests
cargo test -p plinth-runtime  --lib      # hardware, downloads, settings
cargo test -p plinth-engines  --lib      # engine adapters, supervisor, gateway
```

Do not run the whole workspace before every change: the desktop crate alone pulls in about 500
crates. `cargo test --workspace` is for a release build, not for a pull request.

A test, or a proof script under `crates/plinth-desktop/tools`, that runs against a throw-away library must also keep the model
lock files inside that throw-away folder: set `PLINTH_LOCK_DIR` (the `launch` in `tools/drive.mjs` and the CLI spawns in the proof
scripts already do), or `plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir()` for a Rust test. The lock folder is one
per user and named after each file's identity, so a run against a temp library would otherwise add one empty `.lock` file per file it
touched to the owner's `%LOCALAPPDATA%\Plinth\locks`, and only the sweep of a later start would remove them (issue #20).

CI (`.github/workflows/ci.yml`) runs one command on Windows:
`cargo test -p plinth-runtime -p plinth-engines -p plinth-cli --lib`. It is deliberately small
— no `cargo fmt --check` (the tree is not rustfmt-clean yet), no clippy, no desktop or installer
build — so it can be green even when your change needs more than it covers. Integration tests
that start an engine, download a model, bind a port or need a GPU are not in CI: run the ones
that cover your change by hand and say so in the pull request. One integration test is the
exception — `crates/plinth-engines/tests/engine_order.rs` builds the real adapters over a temp
library, passes the card in as `HardwareFacts` and reads no model bytes, so both the Windows job
and the Linux one in `ci-linux.yml` run it by name:

```powershell
cargo test -p plinth-engines --test engine_order
```

CI also runs the desktop UI's node tests, which need no cargo and no build (about 10 seconds). From
`crates/plinth-desktop`, the same command it runs:

```powershell
node --test tools/test-*.mjs
```

One file of that suite, `tools/test-release-build-e2e.mjs`, builds a throwaway release fixture and
needs `pwsh`; it is a Windows test, and the Linux job in `ci-linux.yml` runs the rest.

## The interface speaks two languages

Every user-facing string lives in `crates/plinth-desktop/ui/i18n/en.json` and `zh-CN.json`; the
two files must have the same keys with the same parameters. No CJK string literal belongs in
code — the catalogs are the only place text is written down. From `crates/plinth-desktop`:

```powershell
node tools/check-i18n.mjs
```

It must end with `ok`. It also checks that every key the code asks for exists, that the catalogs
use only inline tags, and that the template cases in `plinth-core` and `ui/js/i18n.js` agree.

## Never commit these

Models and weights (`*.gguf`, `*.safetensors`, `*.basalt`), engine binaries, tokens and keys
(`.env`, `.env.*`, `secrets/`, `keys-test/`, `*.key`, `*.pem`, `*.pfx`), and a diagnostics
package (`plinth-diagnostics-*.zip`). `.gitignore` covers all of them, but check `git status`
before you commit: a redacted diagnostics bundle is still a bundle of your machine.

## Security problems

Do not open a public issue, discussion or pull request. Report it privately through
[SECURITY.md](SECURITY.md) — Security tab, **Report a vulnerability** — and redact tokens, keys
and personal files.

## Questions and ideas

Use [Discussions](https://github.com/Scorp1o117/plinth/discussions) to ask how something works
or to talk through an idea before writing code. Bugs and feature requests go through the issue
templates.

## Where things are

| Path | What it is |
| --- | --- |
| `crates/plinth-core` | content-addressed file store, model manifests, build fingerprints |
| `crates/plinth-runtime` | hardware profile, resumable downloader, data root, settings |
| `crates/plinth-hub` | judge a Hugging Face model from headers: fit, VRAM estimate, quantization |
| `crates/plinth-engines` | the four engine adapters, process supervisor, local gateway |
| `crates/plinth-cli` | `plinth.exe`, the command line for people and for agents |
| `crates/plinth-desktop` | the Tauri 2 app: Rust backend in `src/`, plain JS interface in `ui/` |
| `docs/` | architecture notes, the CLI contract, release records |
| `site/` | the static website |

The license is Apache-2.0; by opening a pull request you agree your change is under it.
