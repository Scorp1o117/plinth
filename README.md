**English** · [简体中文](README.zh-CN.md)
<!-- Languages still to come: README.zh-TW.md (繁體中文), README.ja.md (日本語), README.ko.md (한국어). Add each one to this line in every README when its file exists. -->

<p align="center"><img src="docs/readme/banner.en.webp" alt="Plinth. Ready when your model is." width="100%"></p>

**Plinth runs large language models on your own PC, and keeps them steady.** Pick one and it tells you whether it will run, then downloads it, starts it and connects your apps. Free and open source, for Windows and Linux.

<p align="center">
<a href="https://plinth.sc117.org/download/windows/"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/button-windows-dark.en.svg"><img src="docs/readme/button-windows-light.en.svg" alt="Download for Windows" height="48"></picture></a>
<a href="https://plinth.sc117.org/download/deb/"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/button-deb-dark.svg"><img src="docs/readme/button-deb-light.svg" alt="Download for Linux, .deb" height="48"></picture></a>
<a href="https://plinth.sc117.org/download/appimage/"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/button-appimage-dark.svg"><img src="docs/readme/button-appimage-light.svg" alt="Download for Linux, AppImage" height="48"></picture></a>
</p>

<p align="center"><a id="latest-release"></a>
<a href="https://plinth.sc117.org/">Website</a> · <a href="https://github.com/Scorp1o117/plinth/releases/latest">Release notes and SHA-256</a> · <a href="https://github.com/Scorp1o117/plinth/issues/new/choose">Report a problem</a>
</p>

<p align="center">
<a href="https://github.com/Scorp1o117/plinth/releases/latest"><img src="https://img.shields.io/github/v/release/Scorp1o117/plinth?filter=v*&label=release&color=4b4f52" alt="Latest release"></a>
<a href="https://github.com/Scorp1o117/plinth/releases"><img src="https://img.shields.io/github/downloads/Scorp1o117/plinth/total?label=downloads&color=4b4f52" alt="Total downloads"></a>
<a href="LICENSE"><img src="https://img.shields.io/github/license/Scorp1o117/plinth?label=license&color=4b4f52" alt="License"></a>
</p>

<a href="docs/readme/chat.en.webp"><img src="docs/readme/chat.en.webp" alt="The chat page of Plinth: a conversation with a model running on this PC, with the speed of each reply" width="100%"></a>

<a id="why-plinth"></a>

## Read the header, then decide

What decides whether a model runs is written at the front of its file. Plinth reads only that part, compares it with your video memory, RAM and disk, and tells you whether the model will run and which version to take. You find out before a 40 GB download, not after. Memory and speed are estimates, and the app says so.

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/check-dark.en.svg"><img src="docs/readme/check-light.en.svg" alt="One square of the file, the header, is read and lights up. The answer follows: Qwen3.8 27B, 15.4 GB, fits, about 14.3 of 15.9 GB of video memory." width="100%"></picture>

## Connect once, swap models freely

Your apps connect to plinth, not to a model. Load a different model and the address stays the same, so there is nothing to change in the apps. Cherry Studio, LobeHub, Open WebUI, Chatbox and Cline use the OpenAI format; Claude Code uses Anthropic's. Plinth answers both.

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/plug-dark.svg"><img src="docs/readme/plug-light.svg" alt="Six apps are plugged into the six letters of plinth. Below, the p lets go of one model and takes the next; the apps stay connected." width="100%"></picture>

## Swap the engine, keep the model

llama.cpp, Strata, PolyStrata and Basalt are all in the list. Plinth suggests one for your card and you have the last word. The model you downloaded stays where it is; if an engine needs a converted copy, Plinth asks first. An engine update is tried before it replaces the old build, and you can go back.

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/engines-dark.svg"><img src="docs/readme/engines-light.svg" alt="Engine slabs slide in under a model one after another and push the last one out. The model stays in place." width="100%"></picture>

## Your data stays on this PC

The model runs on your hardware, so your conversations stay there too. No account, no telemetry. Sharing with other devices is off until you turn it on. Only if you set up an outside service with your own API key does a message leave the PC, and you confirm each one. [What Plinth connects to](docs/network-and-privacy.md)

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/home-dark.svg"><img src="docs/readme/home-light.svg" alt="Dots drift inside a computer screen and bounce off its edge. None of them gets out." width="100%"></picture>

## Also in the app

- **Downloads you can trust.** Every file is checked with SHA-256, and a damaged one is set aside instead of installed. Files come from Hugging Face, through its mirror `hf-mirror.com` first by default; the order is yours to change, and ModelScope is optional.
- **Models you already have.** Import a folder without copying it when it is on the same drive.
- **Your own settings.** Context length, GPU layers and cache are adjustable, and each model can keep several named profiles.
- **Numbers.** A live monitor, and a benchmark to compare engines on this PC.

<a id="screenshots"></a>

<details>
<summary><b>More screenshots: finding a model, engines, live monitor</b></summary>

<br>

**Find a model.** Each result says whether it runs on this PC.

<a href="docs/readme/find.en.webp"><img src="docs/readme/find.en.webp" alt="The find page: a model marked as running smoothly, with its file size, video memory estimate and disk space" width="100%"></a>

**Engines.** What is installed, and which one suits this card.

<a href="docs/readme/engines.en.webp"><img src="docs/readme/engines.en.webp" alt="The engines page with the four engines and their installed builds" width="100%"></a>

**Live monitor.** Speed, time to first token, context, video memory and GPU load.

<a href="docs/readme/monitor.en.webp"><img src="docs/readme/monitor.en.webp" alt="The monitor page while a model is running" width="100%"></a>

</details>

<a id="quick-start"></a>

## Three steps to a first reply

1. **Install.** On Windows, run the installer; it needs no administrator rights. It is not code-signed yet, so SmartScreen will warn you: compare the SHA-256 on the release page, then choose **More info → Run anyway**.
2. **Pick a model.** Search for one or import a file you already have. Check the verdict, then confirm the download. An interrupted download resumes, and every file is verified.
3. **Start chatting.** Start the model with the suggested settings and send your first message.

<a id="on-linux-x86_64"></a>

On Linux, install the `.deb` with `sudo apt install ./<file>`, or make the AppImage executable and run it. Requirements, FUSE and updates are in [Install](docs/install.md#linux).

## Connect your apps

Put this in any app that takes an OpenAI-compatible service:

```text
Base URL: http://127.0.0.1:17870/v1
API key:  plinth
```

Claude Code takes the same address without `/v1`. That setup, switching models from an app, several models at once, embeddings, turning thinking off and error codes are in [Connect your apps](docs/connect-apps.md). To open Plinth to your home network, see [LAN access and the admin page](docs/network-and-privacy.md#lan-access). <a id="lan-access-and-the-admin-page-017-managed-in-018"></a>

<a id="engines"></a><a id="which-engine-plinth-recommends"></a>

## Four engines

| Engine | Model files | Graphics card |
| --- | --- | --- |
| [llama.cpp](https://github.com/ggml-org/llama.cpp) | GGUF as it is | Any, or none: CUDA, Vulkan or processor |
| [Strata](https://github.com/Niko1221/Strata) | its own `.strata`, or a GGUF converted once | NVIDIA, AMD RX 6000 and newer, Intel Arc G31 |
| [PolyStrata](https://github.com/simplexai-labs/PolyStrata) | two-part GGUF as it is | NVIDIA, AMD RX 5000 and newer |
| [Basalt](https://github.com/jesdga95/basalt) | its own `.basalt`, or a GGUF converted first | NVIDIA RTX 50 |

**What was tested:** Strata, PolyStrata and Basalt have only been run on one RTX 5070 Ti 16 GB, with Qwen4-35B-A3B. Other models and cards can be tried, and Plinth warns you before it starts them. [Which engine for which card](docs/engines.md)

## Coming soon

Speech to text, text to speech and image generation. They are not in the app yet.

<a id="faq"></a>

## Requirements and limits

- **Windows** 10 or 11, x64.
- **Linux** x86_64 with glibc 2.39 or newer, such as Ubuntu 24.04 or Debian 13. Tested on Ubuntu 24.04 in WSL2; other distributions and Linux installed directly on a PC have not been tested.
- **An NVIDIA card is recommended.** AMD, Intel or no graphics card can be tried. There is no macOS version.
- **Conversions are large.** About 37 GB for a GGUF on Basalt; about 25 GB and an hour on Strata. Both ask first.
- **Downloads have no speed limit setting yet.**
- **LAN sharing is not encrypted.** Use it on a network you trust, never on the public internet.

Windows blocks an engine, error 4551, or another limit? See [Install, requirements and known limits](docs/install.md).

## Documentation

- [Install, requirements and known limits](docs/install.md)
- [Connect your apps](docs/connect-apps.md) · [Engines](docs/engines.md) · [LAN access, the admin page and privacy](docs/network-and-privacy.md) <a id="privacy-and-security"></a>
- [Chat with your own API key](docs/byok-chat-guide.md)
- <a id="for-agents"></a>For agents and scripts: [the `plinth` command](docs/cli-for-agents.md), with `--json` output and fixed exit codes, and [a ready-made skill](skills/plinth-cli/SKILL.md)
- <a id="build-from-source"></a><a id="what-is-in-this-repository"></a>[Build from source, and what is in this repository](docs/build-from-source.md) · [Contributing](CONTRIBUTING.md)

## Add a stone to the plinth

Plinth is made by SC117. If it is useful to you, you can support it on [Ko-fi](https://ko-fi.com/sc117), on [Afdian](https://ifdian.net/a/SC117), or in [other ways](https://sc117.org/support/).

<a id="acknowledgements"></a>

## License

[Apache License 2.0](LICENSE), with a [NOTICE](NOTICE). Copyright 2026 SC117. Please report security problems [privately](SECURITY.md), not in a public issue.

Plinth stands on other people's engines: thank you to llama.cpp, Strata, PolyStrata and Basalt. Their licenses apply to them. The tested Qwen4-35B-A3B files come from [SC117 on Hugging Face](https://huggingface.co/SC117). The typeface is Resource Han Rounded ([OFL 1.1](crates/plinth-desktop/ui/fonts/OFL.txt)). Rust crates are listed in the [third-party notices](crates/plinth-desktop/licenses/THIRD-PARTY-NOTICES.txt), images in [their own notice](docs/readme/NOTICE.md).
