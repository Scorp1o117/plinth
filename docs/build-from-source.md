# Build from source

[简体中文](build-from-source.zh-CN.md) · [README](../README.md)

On Windows you need Windows 10 or 11 x64, Rust 1.85 or newer (MSVC toolchain, `x86_64-pc-windows-msvc`), the Visual Studio Build Tools with the Windows SDK, and Node.js only for the desktop tools.

```powershell
cargo test --workspace
cargo build --release -p plinth-cli                      # target\release\plinth.exe
cargo build -p plinth-desktop --features custom-protocol # debug desktop app with the UI embedded
```

On Linux (Ubuntu 24.04+, the supported floor) you need Rust 1.85 or newer, Node.js for the Tauri CLI, and the Tauri 2 system libraries:

```bash
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev libappindicator3-dev librsvg2-dev patchelf
cd crates/plinth-desktop && npm ci   # the Tauri CLI from the lockfile; the version cannot drift
cargo test --workspace
cargo build --release -p plinth-cli                      # target/release/plinth
cargo build -p plinth-desktop --features custom-protocol # debug desktop app with the UI embedded
```

The installer (NSIS, with updater signing) is built from `crates/plinth-desktop`; `pwsh scripts\release-build.ps1` builds `plinth.exe` first and then the app from the same commit, and needs the updater key (see the file header). The Linux packages follow the same steps in `.github/workflows/linux-package.yml` (`tauri build --bundles deb,appimage --config tauri.linux.json`, no signing key, built on the pinned `ubuntu-24.04` runner so the packages need glibc 2.39 and no newer). `scripts\msvc-env.ps1` is the maintainers' portable-toolchain helper and is not needed with a normal Rust and Build Tools install. The proof scripts in `crates/plinth-desktop/tools` write into a work folder that `PLINTH_WORK` selects (default: the folder above your checkout). Where the app looks for updates and where its links point is set in `crates/plinth-desktop/release-config.env`.

## What is in this repository

| Path | What it is |
| --- | --- |
| `crates/plinth-core` | content-addressed file store, model manifests, build fingerprints |
| `crates/plinth-hub` | judge a Hugging Face model from file lists and GGUF/safetensors headers: fit, VRAM estimate, quantization |
| `crates/plinth-runtime` | hardware profile, resumable downloader, data root and settings |
| `crates/plinth-engines` | engine adapters, process supervisor, unified local gateway, engine updates |
| `crates/plinth-audio-host` | a separate process for local speech (sherpa-onnx); not in the installer |
| `crates/plinth-cli` | `plinth.exe`, the command line, built for people and for agents |
| `crates/plinth-desktop` | the Tauri 2 desktop app (plain HTML, CSS and ES modules, no front-end framework) |
| `site/` | the static website, <https://plinth.sc117.org/> |
| `docs/` | architecture notes, the CLI contract, release notes |
| `docs/roadmap.md` | the version document: what shipped, what the next version plans, deferred work and known limits |
| [`byok-chat-guide.md`](byok-chat-guide.md) | using your own API key in Plinth; the section on including the previous round is not yet released |
| `design/` | tokens, icons, brand marks, mockups |
