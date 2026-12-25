[English](README.md) · **简体中文**
<!-- 还没完成的语言：README.zh-TW.md（繁體中文）、README.ja.md（日本語）、README.ko.md（한국어）。文件做好后，再加进每份 README 的这一行。 -->

<p align="center"><img src="docs/readme/banner.zh-CN.webp" alt="Plinth：台子搭好了，等你的模型" width="100%"></p>

**Plinth 让大模型稳稳跑在你自己的电脑上。** 挑一个模型，它来判断能不能跑，然后下载、启动、接好应用。免费开源，支持 Windows 和 Linux。

<p align="center">
<a href="https://plinth.sc117.org/download/windows/"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/button-windows-dark.zh-CN.svg"><img src="docs/readme/button-windows-light.zh-CN.svg" alt="下载 Windows 版" height="48"></picture></a>
<a href="https://plinth.sc117.org/download/deb/"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/button-deb-dark.svg"><img src="docs/readme/button-deb-light.svg" alt="下载 Linux .deb" height="48"></picture></a>
<a href="https://plinth.sc117.org/download/appimage/"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/button-appimage-dark.svg"><img src="docs/readme/button-appimage-light.svg" alt="下载 Linux AppImage" height="48"></picture></a>
</p>

<p align="center"><a id="最新版本"></a>
<a href="https://plinth.sc117.org/">官网</a> · <a href="https://github.com/Scorp1o117/plinth/releases/latest">更新说明和 SHA-256</a> · <a href="https://github.com/Scorp1o117/plinth/issues/new/choose">反馈问题</a>
</p>

<p align="center">
<a href="https://github.com/Scorp1o117/plinth/releases/latest"><img src="https://img.shields.io/github/v/release/Scorp1o117/plinth?filter=v*&label=%E7%89%88%E6%9C%AC&color=4b4f52" alt="最新版本"></a>
<a href="https://github.com/Scorp1o117/plinth/releases"><img src="https://img.shields.io/github/downloads/Scorp1o117/plinth/total?label=%E4%B8%8B%E8%BD%BD&color=4b4f52" alt="总下载量"></a>
<a href="LICENSE"><img src="https://img.shields.io/github/license/Scorp1o117/plinth?label=%E8%AE%B8%E5%8F%AF%E8%AF%81&color=4b4f52" alt="许可证"></a>
</p>

<a href="docs/readme/chat.zh-CN.webp"><img src="docs/readme/chat.zh-CN.webp" alt="Plinth 的聊天页：正在和本机运行的模型对话，每条回答都标出速度" width="100%"></a>

<a id="为什么用-plinth"></a>

## 先看开头，再决定下不下

模型能不能跑，看文件最前面那一小段就知道。Plinth 只读这一段，对照你的显存、内存和硬盘，告诉你跑不跑得动、该下哪个版本。不用等 40 GB 下完，才发现跑不了。显存和速度是估算值，界面上都会标明。

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/check-dark.zh-CN.svg"><img src="docs/readme/check-light.zh-CN.svg" alt="文件里只有开头一格被读亮，随后给出结论：Qwen3.8 27B，15.4 GB，放得下，显存约用 14.3 GB，共 15.9 GB" width="100%"></picture>

## 应用接一次，模型随便换

应用接的是 plinth，不是某一个模型。换了模型，地址还是那个地址，应用里什么都不用改。Cherry Studio、LobeHub、Open WebUI、Chatbox、Cline 用 OpenAI 格式，Claude Code 用 Anthropic 格式，两种都能接。

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/plug-dark.svg"><img src="docs/readme/plug-light.svg" alt="六个应用分别接在 plinth 的六个字母上。下面的 p 松开一个模型，接上另一个，上面的应用一直连着" width="100%"></picture>

## 换引擎，不动模型

llama.cpp、Strata、PolyStrata、Basalt 都在列表里。Plinth 按你的显卡推荐一个，用哪个由你定。下好的模型原地不动；有的引擎要先转换出一份自己的格式，动手前会问你。引擎更新会先试跑，通过了才替换，也随时能退回旧版。

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/engines-dark.svg"><img src="docs/readme/engines-light.svg" alt="引擎石板一块接一块滑到模型下面，把上一块顶出去，模型一直在原位" width="100%"></picture>

## 你的数据，不出这台电脑

模型在你自己的硬件上跑，聊天内容也就留在这里。不用注册，没有遥测。局域网共享默认关闭，要用才打开。只有你用自己的 API 密钥接了外部服务，消息才会发出去，而且每一条都要你确认。[Plinth 会连哪里](docs/network-and-privacy.zh-CN.md)

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/home-dark.svg"><img src="docs/readme/home-light.svg" alt="光点在电脑屏幕里游动，碰到边框就弹回来，一个也没有出去" width="100%"></picture>

## 还有这些

- **下载放心。** 每个文件都用 SHA-256 校验，坏了就隔离，不会装进模型库。模型来自 Hugging Face，默认先走镜像 `hf-mirror.com`，顺序可以改，也可以选 ModelScope。
- **已有的模型直接用。** 导入同一个盘上的文件夹，不会再占一份空间。
- **参数自己调。** 上下文长度、显卡层数、缓存都能改，一个模型可以存几套配置。
- **心里有数。** 有实时监控，也有测速，可以在这台电脑上比较不同引擎。

<a id="界面截图"></a>

<details>
<summary><b>更多截图：找模型、引擎、实时监控</b></summary>

<br>

**找模型。** 每个结果都写明这台电脑跑不跑得动。

<a href="docs/readme/find.zh-CN.webp"><img src="docs/readme/find.zh-CN.webp" alt="找模型页：标出能否流畅运行、文件大小、预计显存和硬盘占用" width="100%"></a>

**引擎。** 装了哪些，哪个适合这张显卡。

<a href="docs/readme/engines.zh-CN.webp"><img src="docs/readme/engines.zh-CN.webp" alt="引擎页：四个引擎和已安装的版本" width="100%"></a>

**实时监控。** 速度、首字延迟、上下文、显存和显卡占用。

<a href="docs/readme/monitor.zh-CN.webp"><img src="docs/readme/monitor.zh-CN.webp" alt="模型运行时的监控页" width="100%"></a>

</details>

<a id="快速开始"></a>

## 三步聊上第一句

1. **安装。** Windows 上直接运行安装包，不需要管理员权限。安装包还没有代码签名，SmartScreen 会拦一下：先核对发布页上的 SHA-256，再点「更多信息 → 仍要运行」。
2. **挑模型。** 搜一个，或者导入你已有的文件。看过结论再确认下载。断了能接着下，每个文件都会校验。
3. **开始聊。** 用推荐的设置启动模型，发出第一条消息。

<a id="在-linux-上x86_64"></a>

Linux 上，`.deb` 用 `sudo apt install ./<文件名>` 安装；AppImage 加上可执行权限就能运行。系统要求、FUSE 和更新方法见[安装说明](docs/install.zh-CN.md#linux)。

## 接入你的软件

凡是能填 OpenAI 兼容服务的软件，填这两项：

```text
API 地址：http://127.0.0.1:17870/v1
API Key： plinth
```

Claude Code 用同一个地址，去掉 `/v1`。它的完整设置，以及在软件里换模型、同时跑几个模型、嵌入、关掉思考和错误码，都在[接入你的软件](docs/connect-apps.zh-CN.md)。想让家里其他设备也能用，看[局域网访问和管理页面](docs/network-and-privacy.zh-CN.md#局域网访问)。<a id="局域网访问与管理页面017018-起可管理"></a>

<a id="推理引擎"></a><a id="plinth-按哪张显卡推荐哪个引擎"></a>

## 四个引擎

| 引擎 | 模型文件 | 显卡 |
| --- | --- | --- |
| [llama.cpp](https://github.com/ggml-org/llama.cpp) | 直接用 GGUF | 都行，没有也行：CUDA、Vulkan 或 CPU |
| [Strata](https://github.com/Niko1221/Strata) | 自己的 `.strata`，或把 GGUF 转换一次 | NVIDIA、AMD RX 6000 及更新、Intel Arc G31 |
| [PolyStrata](https://github.com/simplexai-labs/PolyStrata) | 直接用分成两片的 GGUF | NVIDIA、AMD RX 5000 及更新 |
| [Basalt](https://github.com/jesdga95/basalt) | 自己的 `.basalt`，或先转换 GGUF | NVIDIA RTX 50 |

**测过什么：** Strata、PolyStrata 和 Basalt 只在一张 RTX 5070 Ti 16 GB 上用 Qwen4-35B-A3B 实际跑过。别的模型和显卡可以试，启动前会提醒你。[哪张显卡用哪个引擎](docs/engines.zh-CN.md)

## 即将上线

语音识别、语音合成、图片生成。现在的版本里还没有。

<a id="系统要求与现阶段说明"></a><a id="常见问题"></a>

## 系统要求和已知限制

- **Windows** 10 或 11，x64。
- **Linux** x86_64，glibc 2.39 或更新，例如 Ubuntu 24.04、Debian 13。只在 WSL2 的 Ubuntu 24.04 里测过，其他发行版和直接装在电脑上的 Linux 还没测。
- **推荐用 NVIDIA 显卡。** AMD、Intel 显卡或者没有独显也可以试。没有 macOS 版。
- **转换很占地方。** GGUF 用在 Basalt 上约 37 GB；Strata 约 25 GB，要一个小时左右。两个都会先问你。
- **下载还不能限速。**
- **局域网共享没有加密。** 只在信得过的网络里用，不要放到公网上。

引擎被 Windows 拦下、报错 4551，或者想看其他限制，见[安装、系统要求和已知限制](docs/install.zh-CN.md)。

## 文档

- [安装、系统要求和已知限制](docs/install.zh-CN.md)
- [接入你的软件](docs/connect-apps.zh-CN.md) · [四个引擎](docs/engines.zh-CN.md) · [局域网访问、管理页面和隐私](docs/network-and-privacy.zh-CN.md) <a id="隐私与安全"></a>
- [用自己的 API 密钥聊天](docs/byok-chat-guide.md#中文)
- <a id="给-agent-用"></a>给 Agent 和脚本：[`plinth` 命令](docs/cli-for-agents.zh-CN.md)，支持 `--json` 输出和固定的退出码，另有[现成的 skill](skills/plinth-cli/SKILL.md)
- <a id="从源码构建"></a><a id="仓库里有什么"></a>[从源码构建，以及仓库里有什么](docs/build-from-source.zh-CN.md) · [参与贡献](CONTRIBUTING.md)

## 给石台添一块石头

Plinth 是 SC117 做的。觉得好用，可以在[爱发电](https://ifdian.net/a/SC117)或 [Ko-fi](https://ko-fi.com/sc117) 支持一下，[其他方式在这里](https://sc117.org/support/)。

<a id="致谢"></a>

## 许可证

[Apache License 2.0](LICENSE)，附 [NOTICE](NOTICE)。Copyright 2026 SC117。安全问题请[私下报告](SECURITY.md)，不要开公开 issue。

Plinth 站在别人的引擎上：感谢 llama.cpp、Strata、PolyStrata 和 Basalt，它们各自适用自己的许可证。测试用的 Qwen4-35B-A3B 文件来自 [SC117 的 Hugging Face](https://huggingface.co/SC117)。字体是资源圆体（[OFL 1.1](crates/plinth-desktop/ui/fonts/OFL.txt)）。Rust 依赖见[第三方声明](crates/plinth-desktop/licenses/THIRD-PARTY-NOTICES.txt)，图片素材见[图片声明](docs/readme/NOTICE.md)。
