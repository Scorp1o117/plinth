<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="site/assets/brand/plinth-app-slab-edge.svg">
  <img src="site/assets/brand/plinth-app-pebble.svg" alt="Plinth" width="96" height="96">
</picture>

# Plinth

**pick a model. plinth runs it.**

[English](README.md) | [简体中文](README.zh-CN.md)

[![Latest release](https://img.shields.io/github/v/release/Scorp1o117/plinth?label=release&color=1C1D1E)](https://github.com/Scorp1o117/plinth/releases/latest) [![Total downloads](https://img.shields.io/github/downloads/Scorp1o117/plinth/total?label=downloads&color=1C1D1E)](https://github.com/Scorp1o117/plinth/releases) [![License](https://img.shields.io/github/license/Scorp1o117/plinth?label=license&color=1C1D1E)](LICENSE) [![Platform](https://img.shields.io/badge/platform-Windows%20x64-1C1D1E)](#requirements-and-limits) [![Website](https://img.shields.io/badge/website-plinth.sc117.org-1C1D1E)](https://plinth.sc117.org/)

### [Download v0.1.5 for Windows x64](https://github.com/Scorp1o117/plinth/releases/download/v0.1.5/Plinth_0.1.5_x64-setup.exe)

Windows x64 installer · [release page](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.5) · [Linux packages](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.5) · <sub>SHA-256 in the release</sub>

[Website](https://plinth.sc117.org/) · [Releases](https://github.com/Scorp1o117/plinth/releases) · [Report an issue](https://github.com/Scorp1o117/plinth/issues/new/choose)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="site/assets/screenshots/workspace-zh-dark.png">
  <img src="site/assets/screenshots/workspace-en-light.png" alt="Plinth Studio: the running model, GPU memory, live speed and the fixed local API address" width="880">
</picture>

</div>

Plinth is a Windows desktop app and command line that runs local language models for you. It checks your hardware, judges whether a Hugging Face model will run on it (without downloading the whole model first), downloads the files, starts an inference engine, and gives every other app one fixed local address: `http://127.0.0.1:17870/v1` (OpenAI-compatible, and Anthropic Messages for tools such as Claude Code). The installer is per-user, needs no administrator rights, and ships an interface in English and Simplified Chinese.

## Why Plinth

<table>
<tr>
<td width="50%" valign="top"><strong>Check the fit before the download</strong><br>Plinth reads GGUF and safetensors headers straight from Hugging Face and says whether this PC can run the model, how much video memory it needs and which quant to take. No 40 GB mistake to undo.</td>
<td width="50%" valign="top"><strong>Recommended, never forced</strong><br>The auto-pick is only advice. Choose the model, the quant and any engine that lists the model, tune context, layers and KV cache, and keep several named profiles per model.</td>
</tr>
<tr>
<td width="50%" valign="top"><strong>Verified, resumable downloads</strong><br>Every file is hashed with SHA-256 while it downloads, a damaged file is quarantined instead of installed, and an existing model folder is imported by content-addressed hard link so the same weights cost disk once.</td>
<td width="50%" valign="top"><strong>One address for every app</strong><br>The port does not change when the model does: OpenAI-compatible on <code>/v1</code>, plus Anthropic Messages. Cherry Studio, Chatbox, VS Code, Open WebUI and Claude Code take the same address.</td>
</tr>
<tr>
<td width="50%" valign="top"><strong>Live monitor and benchmark</strong><br>Prefill and decode speed, time to first token, context usage, and VRAM, RAM and GPU utilisation sampled through NVML once a second, with a built-in benchmark to compare engines on this PC.</td>
<td width="50%" valign="top"><strong>Updates that can go back</strong><br>All four engines update with one click after a start-up test; a failed test keeps the old build and any build can be rolled back. The app itself updates over a separately signed channel.</td>
</tr>
</table>

Also: optional LAN sharing with its own access key (off by default), zero telemetry, and a UI you can switch between Simplified Chinese and English at any time.

## Screenshots

<details>
<summary>More screenshots: monitor, tuning, benchmark</summary>

<br>

<table>
<tr>
<td width="50%" valign="top"><a href="site/assets/screenshots/monitor-en-light.png"><img src="site/assets/screenshots/monitor-en-light.png" alt="Live monitor: speed, context window and NVML GPU metrics" width="100%"></a><br><sub><strong>Live monitor</strong> — tok/s, time to first token, context use, VRAM, RAM and GPU load</sub></td>
<td width="50%" valign="top"><a href="site/assets/screenshots/tuning-light.png"><img src="site/assets/screenshots/tuning-light.png" alt="Run options and video memory estimate" width="100%"></a><br><sub><strong>Run options</strong> — context, GPU layers, KV cache and Flash Attention with a live VRAM estimate and the exact engine command (Chinese UI shown)</sub></td>
</tr>
<tr>
<td width="50%" valign="top"><a href="site/assets/screenshots/bench-light.png"><img src="site/assets/screenshots/bench-light.png" alt="Built-in benchmark and hardware overview" width="100%"></a><br><sub><strong>Benchmark</strong> — prefill, decode and first-token latency on this PC (Chinese UI shown)</sub></td>
<td width="50%" valign="top"><a href="site/assets/screenshots/workspace-zh-light.png"><img src="site/assets/screenshots/workspace-zh-light.png" alt="Plinth Studio in the light theme, Chinese UI" width="100%"></a><br><sub><strong>Studio</strong> — the same view as the hero, Chinese UI, light theme</sub></td>
</tr>
</table>

</details>

## Quick start

1. **Install.** Download [Plinth_0.1.5_x64-setup.exe](https://github.com/Scorp1o117/plinth/releases/download/v0.1.5/Plinth_0.1.5_x64-setup.exe) and run it. It installs for the current user in `%LOCALAPPDATA%\Plinth`, so there is no administrator prompt. The installer has no Windows code signature yet, so SmartScreen will warn: compare the SHA-256 in the release, then choose **More info → Run anyway**.
2. **Pick a model.** Open **Models** and search Hugging Face, or point Plinth at a folder you already have. Plinth reads the headers and tells you whether it fits before anything is downloaded; the first-run wizard offers a model for this PC's class if you would rather be led through it.
3. **Start it and connect.** Press start in **Studio**. Plinth downloads the engine build for this card, verifies it, starts it and serves the fixed address. Copy that address into any app, or use the snippets below.

### On Linux (x86_64)

Linux packages are published with the release: the **deb** is for Debian/Ubuntu and derivatives:

```bash
sudo apt install ./Plinth_<version>_amd64.deb   # pulls in the runtime dependencies, WebKitGTK among them
```

The **AppImage** runs on most distributions without installing anything:

```bash
chmod +x Plinth_<version>_amd64.AppImage && ./Plinth_<version>_amd64.AppImage
```

Both need the WebKitGTK 4.1 runtime (`libwebkit2gtk-4.1-0`, with GTK 3 and libsoup 3): the deb declares it and `apt` installs it; an AppImage bundles most of what it needs but may still not start on a distribution whose system libraries are much older or newer. The engine catalogs carry Linux packages (llama.cpp, Strata, PolyStrata and Basalt CUDA builds), and GPU detection reads `/sys/class/drm`. The Linux build is new and not yet exercised on real hardware the way the Windows build is, so treat engine start on Linux as best-effort, and update a Linux install by downloading the new package. On Windows the installer remains the supported path.

### Connect your apps

**OpenAI-compatible** (Cherry Studio, Chatbox, VS Code, Open WebUI, the OpenAI SDKs):

```text
Base URL: http://127.0.0.1:17870/v1
API key:  plinth        # any value works on this PC; the app's guide suggests this one
```

**Claude Code** uses the Anthropic API, and the address there has no `/v1`:

```powershell
$env:ANTHROPIC_BASE_URL = "http://127.0.0.1:17870"
$env:ANTHROPIC_AUTH_TOKEN = "plinth"
claude --model plinth-local
```

`--model` takes the instance name Plinth shows; `plinth-local` is the fallback the app itself puts there. Plinth converts Anthropic-format requests for the current model (experimental in this release).

**curl**, with the model name from `plinth status --json` (`ready.model`):

```bash
curl http://127.0.0.1:17870/v1/chat/completions -H "Content-Type: application/json" \
     -d '{"model":"<model>","messages":[{"role":"user","content":"Say hi"}]}'
```

## Engines

All four engines are listed and start like any other; nothing is bundled in the installer. Each build is downloaded on demand for this PC's card and checked against its official SHA-256.

| Engine | Upstream | What it reads | Where it runs |
| --- | --- | --- | --- |
| **llama.cpp** | [ggml-org/llama.cpp](https://github.com/ggml-org/llama.cpp) | GGUF directly, no conversion | Any Windows PC: processor, Vulkan, or CUDA 12/13 builds; always the last fallback |
| **Strata** | [Niko1221/Strata](https://github.com/Niko1221/Strata) | a native `.strata` pack, converted once (Qwen4-35B-A3B today) | NVIDIA CUDA 12 (Pascal, Volta, or a driver older than 580) and CUDA 13, AMD HIP (RX 6000 / 7000 / 9000), Intel Arc Battlemage G31 SYCL |
| **PolyStrata** | [simplexai-labs/PolyStrata](https://github.com/simplexai-labs/PolyStrata) | dual-shard GGUF in place, no conversion | NVIDIA CUDA 13, AMD HIP (RDNA 1 to 4 and the integrated parts, such as Strix Halo) |
| **Basalt** | [jesdga95/basalt](https://github.com/jesdga95/basalt) | a native `.basalt` pack; a plain GGUF is converted first, the slower route Basalt documents | RTX 50 (Blackwell) only; pins official v0.7.1 |

### Which engine Plinth recommends

The order is a table of the card's class, and an engine's own answer takes its row out when it has no route for the model at all. `--engine` always wins over this order.

| Card | Order |
| --- | --- |
| RTX 50 (Blackwell), plain GGUF | PolyStrata → Strata → Basalt → llama.cpp |
| RTX 50, a native Basalt pack | Basalt |
| RTX 30 / 40 (Ampere, Ada) | PolyStrata → Strata → llama.cpp |
| RTX 20 / GTX 16 (Turing) | Strata → PolyStrata → llama.cpp |
| GTX 10 / V100 (Pascal, Volta), or a driver older than CUDA 13's floor | Strata (CUDA 12) → llama.cpp (PolyStrata is listed with "no package") |
| AMD RDNA 3, RDNA 4 and Strix Halo | Strata → PolyStrata → llama.cpp |
| AMD RDNA 2 (RX 6000) | llama.cpp → Strata → PolyStrata |
| AMD RDNA 1 (RX 5000) | PolyStrata → llama.cpp (Strata is listed with "no package") |
| Intel Arc Battlemage G31 | Strata (SYCL) → llama.cpp; other Arc cards lead with llama.cpp |
| No supported card, or the processor alone | llama.cpp |

Only one RTX 5070 Ti 16 GB was tested for real, with Qwen4-35B-A3B from the SC117 file set. The AMD, Intel and CUDA 12 packages were downloaded, checked and unpacked here but never run on those cards, and the UI says so on every model card. Another model is offered with a warning, the engine decides, and its own error is shown if it cannot start.

## For agents

`plinth.exe` ships next to the app (`%LOCALAPPDATA%\Plinth` by default; Settings has "Add plinth to my PATH", off by default and user PATH only). It is built for scripts and coding agents: no command reads stdin, output is English, and `--json` is a global flag (`PLINTH_JSON=1` turns it on for the session).

- With `--json`, stdout is **one JSON object** with `"schema": 1` — or, for commands that stay up (`run`, `serve`, `gateway`, `quickstart`, `metrics live`), one object per line with an `"event"` name.
- A failure prints one object on stderr and nothing on stdout, for example `{"schema":1,"error":{"code":"model_not_found","params":{"id":"x"},"message":"no model \"x\" in the library"}}`.
- The exit code is the verdict:

| Code | Meaning |
| ---: | --- |
| 0 | done |
| 1 | error; with `--json` the reason is on stderr |
| 2 | a check said no: stale stamp, corrupt blob or hash mismatch, model does not fit, a guard refused |
| 3 | missing: no such model, file, blob or repository; nothing answers at that address |
| 4 | refused because an engine or model is running or loading |
| 5 | cancelled before the work finished |
| 6 | engine update failed; the old build is still active |
| 64 | usage error |

```powershell
$plinth = Join-Path (Get-ItemProperty 'HKCU:\Software\SC117\Plinth').'(default)' 'plinth.exe'
& $plinth hub probe Qwen/Qwen3-0.6B-GGUF --quick --json    # judge a repo from its headers, exit 0
& $plinth models fit <model> --json                        # exit 0 fits, 2 does not
& $plinth download <repo> <file> --dry-run --json          # ask what a download would write, write nothing
& $plinth run <model.gguf> --json                          # a ready line carries api_base and model
```

The full contract — every command, what it prints, what it writes and which guard it keeps — is in [docs/cli-for-agents.md](docs/cli-for-agents.md). A ready-made agent skill is in [skills/plinth-cli](skills/plinth-cli/SKILL.md).

## Build from source

You need Windows 10 or 11 x64, Rust 1.85 or newer (MSVC toolchain, `x86_64-pc-windows-msvc`), the Visual Studio Build Tools with the Windows SDK, and Node.js only for the desktop tools.

```powershell
cargo test --workspace
cargo build --release -p plinth-cli                      # target\release\plinth.exe
cargo build -p plinth-desktop --features custom-protocol # debug desktop app with the UI embedded
```

The installer (NSIS, with updater signing) is built from `crates/plinth-desktop`; `pwsh scripts\release-build.ps1` builds `plinth.exe` first and then the app from the same commit, and needs the updater key (see the file header). The Linux packages follow the same steps in `.github/workflows/linux-package.yml` (`tauri build --bundles deb,appimage --config tauri.linux.json`, no signing key). `scripts\msvc-env.ps1` is the maintainers' portable-toolchain helper and is not needed with a normal Rust and Build Tools install. The proof scripts in `crates/plinth-desktop/tools` write into a work folder that `PLINTH_WORK` selects (default: the folder above your checkout). Where the app looks for updates and where its links point is set in `crates/plinth-desktop/release-config.env`.

## Requirements and limits

- **Windows 10 or 11 x64 is the tested platform.** Linux x86_64 packages exist as CI artifacts (see "On Linux" above) but are not yet exercised on real hardware, and there is no macOS build. An NVIDIA CUDA card is recommended; AMD, Intel and the processor alone run through llama.cpp and the engines' own Windows packages.
- **The installer is not code-signed.** Windows SmartScreen warns on first run; verify the SHA-256 before you continue. App updates carry a separate updater signature, and engine updates only install builds whose checksum is pinned in Plinth or published by GitHub's own API.
- **Engines are downloaded on demand, never bundled.** The specialist engines were verified on one model family, on one PC; another model is offered with a warning and the engine decides. A GGUF on Basalt is converted first (about 37 GB, only after you agree, and slower than a native pack), and a Strata conversion today is about 25 GB and about 60 minutes.
- **PolyStrata maps about 11.5 GB of per-layer table into RAM.** With less free memory than the verified run had it pages from disk, so loading is slower; Plinth warns rather than refusing.
- **Estimates are estimates.** Video memory, loading progress and non-live speed are worked out from this PC and the file headers, and the interface marks them as such. Downloads cannot be speed-limited yet.

## Privacy and security

- **Zero telemetry.** No analytics, no accounts, no crash reporting. Plinth talks to Hugging Face for models and to GitHub for updates, and to nothing else.
- **Remote access is off by default.** Turned on, it listens on the local network over plain HTTP with its own access key: that is for a trusted LAN, and a VPN or another encrypted link is the answer across networks. Remote management and remote auto-load are separately off by default.
- **Secrets stay in Windows.** The Hugging Face token and the gateway keys live in Windows Credential Manager, not in a settings file; older plaintext values are migrated and cleared.
- **Feedback shows a preview first.** The diagnostic bundle is redacted for your keys and user folder, engine logs are not attached by default, and the browser opens only after you confirm.

## What is in this repository

| Path | What it is |
| --- | --- |
| `crates/plinth-core` | content-addressed file store, model manifests, build fingerprints |
| `crates/plinth-hub` | judge a Hugging Face model from file lists and GGUF/safetensors headers: fit, VRAM estimate, quantization |
| `crates/plinth-runtime` | hardware profile, resumable downloader, data root and settings |
| `crates/plinth-engines` | engine adapters, process supervisor, unified local gateway, engine updates |
| `crates/plinth-cli` | `plinth.exe`, the command line, built for people and for agents |
| `crates/plinth-desktop` | the Tauri 2 desktop app (plain HTML, CSS and ES modules, no front-end framework) |
| `site/` | the static website, <https://plinth.sc117.org/> |
| `docs/` | architecture notes, the CLI contract, release notes |
| `docs/roadmap.md` | the version document: what shipped, what the next version plans, deferred work and known limits |
| `design/` | tokens, icons, brand marks, mockups |

## License

Apache License 2.0, see [LICENSE](LICENSE) and [NOTICE](NOTICE). Copyright 2026 SC117. Security problems go through [SECURITY.md](SECURITY.md), not a public issue.

## Acknowledgements

Plinth is a shell around other people's engines, and their licences and documentation travel with them: [llama.cpp](https://github.com/ggml-org/llama.cpp), [Strata](https://github.com/Niko1221/Strata), [PolyStrata](https://github.com/simplexai-labs/PolyStrata) and [Basalt](https://github.com/jesdga95/basalt). The verified Qwen4-35B-A3B file set comes from SC117 on Hugging Face: <https://huggingface.co/SC117>. The UI font is Resource Han Rounded (SIL Open Font License 1.1, `crates/plinth-desktop/ui/fonts/OFL.txt`); third-party Rust crates are listed in `crates/plinth-desktop/licenses/THIRD-PARTY-NOTICES.txt`, and the installer carries the same notices in its `licenses` folder.

---

<sub>This README is in English. The same content in Simplified Chinese is in [README.zh-CN.md](README.zh-CN.md).</sub>
