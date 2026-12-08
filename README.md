# Plinth

Plinth is a Windows desktop app and command line that runs local language models for you. It checks your hardware, judges
whether a Hugging Face model will run on it (without downloading the whole model first), downloads the files, starts an
inference engine, and gives every other app one fixed local address: `http://127.0.0.1:17870/v1` (OpenAI-compatible, and
Anthropic Messages for tools such as Claude Code).

**Website: <https://plinth.sc117.org/>** — what Plinth does, the download and the update notes.

**Status: 0.1.0, not released yet.** There is no installer to download from this repository so far. The code is here so you can
read it, build it and report problems.

- **Windows x64 only.** There is no macOS or Linux build.
- **Engines are downloaded on demand, never bundled.** llama.cpp is the main engine. Strata, PolyStrata and Basalt are
  listed and can be started like it, each with the Windows package for this PC's card: CUDA 13, CUDA 12 for Pascal and Volta and
  any card on a driver older than 580, AMD HIP for RDNA 1 to 4 and Strix Halo, and SYCL for Intel Arc Battlemage G31. In Plinth the three
  specialists are only verified with one model family (Qwen4-35B-A3B from SC117, on one NVIDIA PC, RTX 5070 Ti 16 GB); the AMD,
  Intel and CUDA 12 packages were downloaded, checked and unpacked here but not run on their cards, and the UI says so. Another
  model is offered with a warning and the engine decides. On an RTX 50 a plain GGUF starts with PolyStrata, which reads the files
  in place; Basalt comes first only for its own native pack, and converting a GGUF into one (about 37 GB, only after you agree) is
  the slower path Basalt itself describes. PolyStrata maps an 11.5 GB table into RAM and pages it from disk when RAM is short, so
  that is a warning rather than a gate. Memory, context length and the engines' own options are worked out from this PC, and
  Plinth warns where a model is tight instead of refusing to start it.
- The interface is in English and Simplified Chinese.
- The installer will not be code-signed in 0.1.0 (Windows SmartScreen will warn). App updates are signed with a separate key.
- Remote access is off by default. When you turn it on it is plain HTTP for a trusted local network.

## What is in this repository

| Path | What it is |
| --- | --- |
| `crates/plinth-core` | content-addressed file store, model manifests, build fingerprints |
| `crates/plinth-hub` | judge a Hugging Face model from file lists and GGUF/safetensors headers: fit, VRAM estimate, quantization |
| `crates/plinth-runtime` | hardware profile, resumable downloader, data root and settings |
| `crates/plinth-engines` | engine adapters, process supervisor, unified local gateway, engine updates |
| `crates/plinth-cli` | `plinth.exe`, the command line, built for people and for agents |
| `crates/plinth-desktop` | the Tauri 2 desktop app (plain HTML, CSS and ES modules, no front-end framework) |
| `docs/` | architecture notes, the CLI contract, release notes |
| `design/` | tokens, icons, brand marks, mockups |

## Command line for agents

`plinth.exe` is meant to be driven by scripts and coding agents: every command has a JSON mode, stable exit codes, and no
prompts. The full contract is in [docs/cli-for-agents.md](docs/cli-for-agents.md). A ready-made agent skill is in
[skills/plinth-cli](skills/plinth-cli/SKILL.md).

The desktop installer includes `plinth.exe` next to the app (per-user folder, `%LOCALAPPDATA%\Plinth` by default). Settings has a
"Command line" card with its path and an "Add plinth to my PATH" switch (off by default, user PATH only). The command line and the
app share `%APPDATA%\Plinth\settings.json`. To build the installer with the command line in it, run `pwsh scripts\release-build.ps1`
(needs the updater key, see the file header); it builds `plinth.exe` first, then the app, from the same commit.

## Build

You need Windows 10 or 11 x64, Rust 1.85 or newer (MSVC toolchain, `x86_64-pc-windows-msvc`), the Visual Studio Build Tools
with the Windows SDK, and Node.js only for the desktop tools.

```powershell
cargo test --workspace
cargo build --release -p plinth-cli        # target\release\plinth.exe
cargo build -p plinth-desktop --features custom-protocol   # debug desktop app with the UI embedded
```

The installer (NSIS, with updater signing) is built from `crates/plinth-desktop`; see
[crates/plinth-desktop/README.md](crates/plinth-desktop/README.md). `scripts/msvc-env.ps1` is the maintainers' portable-toolchain
helper and is not needed with a normal Rust and Build Tools install. The proof scripts in `crates/plinth-desktop/tools` write
into a work folder that `PLINTH_WORK` selects (default: the folder above your checkout).

Where the app looks for updates and where its links point is set in `crates/plinth-desktop/release-config.env`
(`Scorp1o117/plinth`).

## Reporting problems

Use the issue forms ("Report an issue" in the app fills the bug form for you, after showing a preview). Security problems go
through [SECURITY.md](SECURITY.md), not a public issue.

## License

Apache License 2.0, see [LICENSE](LICENSE) and [NOTICE](NOTICE). Copyright 2026 SC117. The UI font is Resource Han Rounded
(SIL Open Font License 1.1, see `crates/plinth-desktop/ui/fonts/OFL.txt`). Third-party Rust crates are listed in
`crates/plinth-desktop/licenses/THIRD-PARTY-NOTICES.txt`. The inference engines Plinth downloads keep their own licenses.

---

## 中文简介

Plinth 是一个只支持 **Windows x64** 的本地大模型工具（桌面应用加命令行）：检测你的硬件，不用先下载整个模型就能判断 Hugging Face
上的模型能不能跑，下载文件，启动推理引擎，并给所有软件一个固定的本地地址 `http://127.0.0.1:17870/v1`（兼容 OpenAI，也兼容 Anthropic Messages）。

**主页：<https://plinth.sc117.org/>**——介绍、下载和更新说明。

- **状态：0.1.0，尚未发布。** 这个仓库目前没有安装包可下载。
- 推理引擎按需下载，不随安装包分发。llama.cpp 是主要引擎；Strata、PolyStrata、Basalt 和它一样直接列出、可以直接启动，各自下载这张显卡对应的 Windows 包：CUDA 13、Pascal 和 Volta（以及驱动低于 580）用的 CUDA 12、RDNA 1-4 和 Strix Halo 的 AMD HIP，以及 Intel Arc Battlemage G31 的 SYCL。三套专用引擎在 Plinth 里只用 Qwen4-35B-A3B 在一台 NVIDIA 电脑上真跑过；AMD、Intel 和 CUDA 12 的包只做到下载、校验和解压，没有在对应显卡上跑过，界面会照实说明。其他模型会先给出警告，由引擎决定能不能跑。RTX 50 上普通 GGUF 由 PolyStrata 领跑（直接读文件），只有 Basalt 原生包才让它排第一；把 GGUF 转成原生包（约 37 GB，你确认后才会开始）是 Basalt 自己说的更慢的那条路。PolyStrata 映射约 11.5 GB 的逐层表，空闲内存少于验证时的约 12 GB 时从磁盘分页，Plinth 只提示不拦启动。
- 界面支持简体中文和英文。远程访问默认关闭。
- 构建见上面的 Build。命令行契约见 [docs/cli-for-agents.md](docs/cli-for-agents.md)。
- 许可证：Apache-2.0。安全问题请按 [SECURITY.md](SECURITY.md) 私下报告，不要开公开 issue。
