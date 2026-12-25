# Contributing to Plinth

Plinth is a one-person project, but patches are welcome. Keep changes small, explain what you
verified, and say what you could not verify. `main` is pull-request only, so nothing lands
without review.

Risk-based review levels, merge readiness, issue handling and release windows are in
[docs/maintenance-cadence.md](docs/maintenance-cadence.md).

## Requirements

- **Windows 10 or 11 x64, or Linux x86_64.** Plinth ships for both, and CI tests both. There is no macOS build. On Linux,
  Ubuntu 24.04 is the reference: the packages are built there and need glibc 2.39 or newer.
- **Rust 1.85 or newer** — the `rust-version` the workspace declares. On Windows use the MSVC toolchain
  (`x86_64-pc-windows-msvc`) with the Visual Studio Build Tools and the Windows SDK.
- **On Linux, the Tauri 2 system libraries** if you build the desktop crate:
  `sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev libappindicator3-dev librsvg2-dev patchelf`.
- **On Windows, the project-local MSVC and SDK, if you build with the maintainers' portable toolchain**
  instead of a normal Rust install: dot-source `scripts\msvc-env.ps1` in the PowerShell session
  before you build the desktop crate (`. .\scripts\msvc-env.ps1`). It points the linker at the
  local MSVC and SDK and keeps cargo and rustup out of the system folders. It is not part of the
  repository — it expects a toolchain that already exists on the machine — so a normal Rust and
  Build Tools install needs none of it.
- **On Windows, if `cargo` is not on your PATH, use the wrapper:** `scripts\cargo.cmd` (with `scripts\cargo.ps1` behind it) does the same setup as `scripts\msvc-env.ps1` and forwards every argument, so `scripts\cargo.cmd test -p plinth-runtime --lib` works from cmd, PowerShell, bash or an agent's shell without dot-sourcing anything. It is the same cargo, one command longer.
- **Node.js only for the UI checks**, the proof scripts and the Tauri CLI under `crates/plinth-desktop`. The interface is
  plain HTML, CSS and ES modules in `crates/plinth-desktop/ui`: no bundler, no front-end framework, and the UI tests need no
  `npm install`. Only building packages does (`npm ci`, which brings the Tauri CLI).

Build commands for both systems are in [docs/build-from-source.md](docs/build-from-source.md).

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
cargo test -p plinth-hub      --lib      # judging a model from its headers
cargo test -p plinth-cli      --lib      # the command line
```

The commands are the same on Windows and Linux. Some `plinth-engines` tests start a stand-in engine that `--lib` does not
build, so build it first: `cargo build -p plinth-engines --bin plinth_fake_engine`.

Do not run the whole workspace before every change: the desktop crate alone pulls in about 500
crates. `cargo test --workspace` is for a release build, not for a pull request.

A test, or a proof script under `crates/plinth-desktop/tools`, that runs against a throw-away library must also keep the model
lock files inside that throw-away folder: set `PLINTH_LOCK_DIR` (the `launch` in `tools/drive.mjs` and the CLI spawns in the proof
scripts already do), or `plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir()` for a Rust test. The lock folder is one
per user and named after each file's identity, so a run against a temp library would otherwise add one empty `.lock` file per file it
touched to the owner's `%LOCALAPPDATA%\Plinth\locks`, and only the sweep of a later start would remove them (issue #20).

CI runs on Windows (`.github/workflows/ci.yml`) and Linux (`ci-linux.yml`). The unit tests are

```text
Windows: cargo test -p plinth-runtime -p plinth-engines -p plinth-cli --lib
Linux:   cargo test -p plinth-core -p plinth-runtime -p plinth-engines -p plinth-cli -p plinth-hub --lib
```

Both jobs then run, by name, the integration tests that need no real engine, model or GPU: `engine_order`, `contract_v1`,
`runner`, `registry`, `gateway_instances` and `instances_gateway_lock` of `plinth-engines`, and a few command-line tests of
`plinth-cli`. Windows adds `lan_chat` and `cargo check -p plinth-desktop`. For example:

```powershell
cargo test -p plinth-engines --test engine_order
```

CI is deliberately small — no `cargo fmt --check` (the tree is not rustfmt-clean yet), no clippy, no installer build — so it
can be green even when your change needs more than it covers. Tests that start a real engine, download a model or need a GPU
are not in CI: run the ones that cover your change by hand and say so in the pull request. The Linux packages have their own
workflow, `linux-package.yml`.

CI also runs the desktop UI's node tests, which need no cargo and no build (about 10 seconds). From
`crates/plinth-desktop`, the same command it runs:

```powershell
node --test tools/test-*.mjs
```

One file of that suite, `tools/test-release-build-e2e.mjs`, builds a throwaway release fixture and
needs `pwsh`; it is a Windows test, and the Linux job in `ci-linux.yml` runs the rest.

If you change the download links of the website, run `node --test scripts/render-release-site.test.mjs`. If you change the
pictures of the README, see [docs/readme/source/README.md](docs/readme/source/README.md).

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
| `crates/plinth-audio-host` | a separate process for local speech (sherpa-onnx); not in the installer |
| `crates/plinth-cli` | `plinth` (`plinth.exe` on Windows), the command line for people and for agents |
| `crates/plinth-desktop` | the Tauri 2 app: Rust backend in `src/`, plain JS interface in `ui/` |
| `docs/` | user guides, architecture notes, the CLI contract, release records |
| `docs/readme/` | the pictures in the READMEs, and the script and words they are drawn from |
| `site/` | the static website |
| `design/` | tokens, icons, brand marks, mockups |
| `scripts/` | release, website and maintenance scripts |
| `skills/plinth-cli` | a skill that teaches an agent the command line |
| `tools/engine-package` | author tools for engine packages |

The license is Apache-2.0; by opening a pull request you agree your change is under it.
