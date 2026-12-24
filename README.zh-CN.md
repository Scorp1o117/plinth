<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="site/assets/brand/plinth-app-slab-edge.svg">
  <img src="site/assets/brand/plinth-app-pebble.svg" alt="Plinth" width="96" height="96">
</picture>

# Plinth

**选好模型，交给 Plinth**

[English](README.md) | [简体中文](README.zh-CN.md)

[![最新版本](https://img.shields.io/github/v/release/Scorp1o117/plinth?label=%E7%89%88%E6%9C%AC&color=1C1D1E)](https://github.com/Scorp1o117/plinth/releases/latest) [![总下载量](https://img.shields.io/github/downloads/Scorp1o117/plinth/total?label=%E4%B8%8B%E8%BD%BD&color=1C1D1E)](https://github.com/Scorp1o117/plinth/releases) [![许可证](https://img.shields.io/github/license/Scorp1o117/plinth?label=%E8%AE%B8%E5%8F%AF%E8%AF%81&color=1C1D1E)](LICENSE) [![平台](https://img.shields.io/badge/%E5%B9%B3%E5%8F%B0-Windows%20%7C%20Linux-1C1D1E)](#系统要求与现阶段说明) [![主页](https://img.shields.io/badge/%E4%B8%BB%E9%A1%B5-plinth.sc117.org-1C1D1E)](https://plinth.sc117.org/)

### [下载（Windows x64）](https://plinth.sc117.org/download/windows/) · [Linux x86_64：.deb](https://plinth.sc117.org/download/deb/) · [Linux x86_64：AppImage](https://plinth.sc117.org/download/appimage/)

Windows x64 安装包 · Linux x86_64（Ubuntu 24.04+、Debian 13+；AppImage 直接运行需要 FUSE） · [发布页](https://github.com/Scorp1o117/plinth/releases/latest) · <sub>SHA-256 在发布页里</sub>

[主页](https://plinth.sc117.org/) · [Releases](https://github.com/Scorp1o117/plinth/releases) · [报告问题](https://github.com/Scorp1o117/plinth/issues/new/choose)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="site/assets/screenshots/workspace-zh-dark.png">
  <img src="site/assets/screenshots/workspace-zh-light.png" alt="Plinth 工作台：运行中的模型、显存占用、实时速度与固定本机接口地址" width="880">
</picture>

</div>

Plinth 是一个桌面应用加命令行，同时支持 Windows 10/11 x64 与 Linux x86_64（Ubuntu 24.04+、Debian 13+）：检测你的硬件，不用先下载整个模型就能判断 Hugging Face 上的模型能不能跑，下载文件，启动推理引擎，并给所有软件一个固定的本地地址 `http://127.0.0.1:17870/v1`（兼容 OpenAI，也兼容 Anthropic Messages，Claude Code 这类工具可以直接用）。Windows 安装包按当前用户安装，不需要管理员权限；Linux 的 deb 用 `apt` 系统级安装。界面支持简体中文和英文。

## 最新版本

[查看完整发布说明和校验值](https://github.com/Scorp1o117/plinth/releases/latest)

## 为什么用 Plinth

<table>
<tr>
<td width="50%" valign="top"><strong>先算显存，再决定下不下</strong><br>直接读取 Hugging Face 仓库的 GGUF / safetensors 文件头，结合本机显存、内存与磁盘空间，给出能不能跑、要占多少显存、该选哪个量化的结论，不会先下 40 GB 才发现不合适</td>
<td width="50%" valign="top"><strong>自动推荐，但不强加</strong><br>自动挑选只是建议：模型、量化文件、可用引擎都能自己选，上下文长度、显卡层数与 KV 缓存可手动调，并给同一个模型存多套命名配置</td>
</tr>
<tr>
<td width="50%" valign="top"><strong>下载全程校验，可续传</strong><br>边下载边算 SHA-256，损坏的文件自动隔离而不是装进库里；已有的本地模型文件夹按内容寻址硬链接导入，同一份权重只占一次磁盘。默认来源仍是 Hugging Face；设置里可以选择 ModelScope，退回顺序写明（#80 第二阶段；校验仍按 Hugging Face 的指纹）</td>
<td width="50%" valign="top"><strong>换模型不改端口</strong><br>固定在本机 <code>/v1</code> 上提供 OpenAI 与 Anthropic Messages 接口：Cherry Studio、Chatbox、VS Code、Open WebUI 和 Claude Code 填同一个地址</td>
</tr>
<tr>
<td width="50%" valign="top"><strong>实时监控与内建测速</strong><br>预填充与解码速度、首字延迟、上下文占用，以及每秒通过 NVML 采样的显存、内存与显卡利用率；内建测速可以在同一台机器上对比不同引擎</td>
<td width="50%" valign="top"><strong>更新能退回去</strong><br>四套引擎都能一键更新，更新前先做启动测试；测试不通过就继续用旧版，随时可以回滚。应用本身有独立签名保护的自动更新通道</td>
</tr>
</table>

另外：可选局域网共享和管理页面（默认关闭；自己的局域网里不需要密钥，也可以要求密钥）、零遥测，以及随时可以切换的简体中文 / English 界面

## 界面截图

<details>
<summary>更多截图：实时监控、显存预估与参数、内建测速</summary>

<br>

<table>
<tr>
<td width="50%" valign="top"><a href="site/assets/screenshots/monitor-en-light.png"><img src="site/assets/screenshots/monitor-zh-light.png" alt="实时监控：速度、上下文窗口与 NVML 显卡数据" width="100%"></a><br><sub><strong>实时监控</strong>——每秒采样速度、首字延迟、上下文占用、显存、内存与显卡利用率</sub></td>
<td width="50%" valign="top"><a href="site/assets/screenshots/tuning-light.png"><img src="site/assets/screenshots/tuning-light.png" alt="运行选项与显存预估" width="100%"></a><br><sub><strong>运行选项</strong>——上下文、显卡层数、KV 缓存与 Flash Attention，配实时显存预估和实际启动命令</sub></td>
</tr>
<tr>
<td width="50%" valign="top"><a href="site/assets/screenshots/bench-light.png"><img src="site/assets/screenshots/bench-light.png" alt="内建测速与硬件总览" width="100%"></a><br><sub><strong>内建测速</strong>——在这台电脑上测预填充、解码速度与首字延迟</sub></td>
<td width="50%" valign="top"><a href="site/assets/screenshots/workspace-en-light.png"><img src="site/assets/screenshots/workspace-en-light.png" alt="Plinth 工作台的英文界面与浅色主题" width="100%"></a><br><sub><strong>工作台</strong>——和首图同一个界面，English 与浅色主题</sub></td>
</tr>
</table>

</details>

## 快速开始

1. **安装。** 下载 [Windows 安装包](https://plinth.sc117.org/download/windows/) 并运行。它装在当前用户的 `%LOCALAPPDATA%\Plinth`，不会弹管理员权限。安装包还没有 Windows 代码签名，SmartScreen 会提示：先核对发布页上的 SHA-256，再点「更多信息 → 仍要运行」。
2. **选择模型。** 跟随首次使用引导搜索模型，或导入已有的本地模型。确认下载前先查看兼容性提示。
3. **开始对话。** 用推荐参数启动模型，等模型就绪后发出第一条消息。需要调整上下文时，打开该模型的启动参数页。

如果你已经把分片 GGUF 手动放进模型库（`models/local/<模型>/`），桌面端模型列表可能不显示它，导入对话框也会拒绝已在模型库内的文件夹。[手动放入的分片 GGUF：用显式路径做只读预览](docs/hand-placed-model-preview.md) 说明如何用 `plinth run <第一片> --dry-run` 检查它，而不移动、复制或登记文件，也不改变模型列表（包含带空格的引号路径和标准分片名示例）。

### 在 Linux 上（x86_64）

Linux 包在固定的 `ubuntu-24.04` runner 上构建：**.deb** 面向 Debian / Ubuntu 及其衍生发行版，**AppImage** 面向其他发行版。直达下载：[.deb](https://plinth.sc117.org/download/deb/) · [AppImage](https://plinth.sc117.org/download/appimage/)。

在下载目录中执行对应命令。将下方的 `VERSION` 替换为下载文件名中的版本号。

```bash
sudo apt install ./Plinth_VERSION_amd64.deb   # 会装上运行时依赖，包括 WebKitGTK
```

```bash
chmod +x Plinth_VERSION_amd64.AppImage && ./Plinth_VERSION_amd64.AppImage
```

两个包都要求 glibc 2.39 或更新——Ubuntu 24.04+ 或 Debian 13+；Debian 12 及更早跑不了这个构建。deb 里声明了 WebKitGTK 4.1 的运行时库（`libwebkit2gtk-4.1-0`，以及 GTK 3 与 libsoup 3），GTK 3 写成 `libgtk-3-0t64 | libgtk-3-0`，所以 Ubuntu 24.04（那里的包名是 `libgtk-3-0t64`）和老名字的发行版 `apt` 都能解析；AppImage 自带所需库，包括与显卡厂商无关的 GL/EGL 分发库 `libEGL.so.1`、`libGL.so.1`、`libGLX.so.0`、`libGLdispatch.so.0`，所以 host 没装 `libegl1` 也能启动，但在系统库版本差得远的发行版上仍可能起不来。AppImage 也把命令行放在 `usr/bin/plinth`，在应用及其子进程看到的 PATH 里排在最前，所以在它的环境里 `plinth --version` 可以直接用；deb 把同一个命令装在 `/usr/bin/plinth`。系统没有 FUSE 时 AppImage 没法直接挂载运行：用 `./Plinth_VERSION_amd64.AppImage --appimage-extract-and-run`，或者 `--appimage-extract` 后跑 `squashfs-root/AppRun`。引擎目录带 Linux 包了（llama.cpp、Strata 的 CUDA 和 AMD HIP 版、PolyStrata 和 Basalt 的 CUDA 版），显卡从 `/sys/class/drm` 读。

此前的 Linux 测试环境和项目包括在 WSL2 的 Ubuntu 24.04 + RTX 4080 SUPER 上——release 构建、`plinth hw` 硬件识别、llama.cpp CUDA 冒烟（6/6）、deb 安装加桌面首屏、AppImage 解包加桌面。其他发行版和裸机 Linux 还没跑过，Strata/Basalt 在 Linux 上启动仍按「新功能」看待。这些包没有签名。从 0.1.7 起应用自己更新它们：AppImage 下载新版本、核对 `latest.json` 里的 SHA-256 和文件大小后替换自身，不需要 root；deb 安装会下载新包并显示 `sudo apt install ./Plinth_<version>_amd64.deb` 命令给你执行（Plinth 不会运行 `sudo`）。0.1.8 起清单也可以经镜像到达，旁边带一个独立的 `latest.json.minisig`，来源按顺序尝试。0.1.9 要求清单签名有效（见 [docs/update-channel.md](docs/update-channel.md)）。Windows 上仍以安装包为正式支持的路径。细节与限制见 [docs/linux-updates.md](docs/linux-updates.md)。

### 接入你的软件

**OpenAI 兼容**（Cherry Studio、Chatbox、VS Code、Open WebUI、OpenAI 的 SDK）：

```text
API 地址：http://127.0.0.1:17870/v1
API Key：plinth        # 只在本机用时填任意值都可以，应用的连接指南里用的是这个
```

**Claude Code** 走 Anthropic 接口，那里的地址不带 `/v1`：

```powershell
$env:ANTHROPIC_BASE_URL = "http://127.0.0.1:17870"
$env:ANTHROPIC_AUTH_TOKEN = "plinth"
claude --model plinth-local
```

`--model` 填 Plinth 里显示的实例名，`plinth-local` 是应用自己放在那里的兜底值。Plinth 会把 Anthropic 格式的请求转给当前模型（本次发布为实验功能）。

**curl**，模型名取 `plinth status --json` 里的 `ready.model`：

```bash
curl http://127.0.0.1:17870/v1/chat/completions -H "Content-Type: application/json" \
     -d '{"model":"<模型名>","messages":[{"role":"user","content":"Say hi"}]}'
```

会思考的模型（Qwen3 以及同类模板）回答前先写思考。想直接回答，加上 `"reasoning_effort": "none"`，或
`"chat_template_kwargs": {"enable_thinking": false}`；Anthropic 的 `/v1/messages` 用 `"thinking": {"type": "disabled"}`。
网关会把它们转成当前引擎读的字段（llama.cpp 的聊天模板）；Strata、PolyStrata 和 Basalt 在启动时决定是否思考，
请求改不了。`GET /health` 会说明是哪种。详见 [`docs/cli-for-agents.md`](docs/cli-for-agents.md)。

**同时运行多个模型。** 要让两个或多个已登记的本地实例常驻在同一个网关后面，用 `plinth instance create` 写实例定义
（模型和对应引擎的构建必须已经装在那个库里），用 `plinth serve --instances` 启动服务这些定义的网关，再用
`plinth instance start <别名>` 分别启动它们；启动其中一个不会停掉另一个。所有命令都用同一个库（设置了
`--library <目录>` 或 `PLINTH_LIBRARY` 就用它，否则用应用当前的库）。`GET /v1/models` 会列出 `/v1` 实际接受的全部
模型名（每个实例的 `alias` 和可选的 `model_alias`），把其中的名字填进请求的 `model` 就能按名选择实例，请求地址用
`plinth serve --instances` 打印的基地址；也可以用 `/i/<别名>/v1/...` 按路径固定实例。桌面端仍只运行工作区里的一个
模型；完整步骤见 [`docs/cli-for-agents.md`](docs/cli-for-agents.md) 的 Instances 一节。

**两个客户端同时请求。** 从 `GET /v1/models` 读取每个实例实际可路由的 id（实例的 `alias`，以及可选的 `model_alias`），
把它填进各自客户端的 `model` 字段——例如 [`docs/cli-for-agents.md`](docs/cli-for-agents.md) 的配方里，一个客户端填
`agent`，另一个填 `translate`。请求带 `"stream":true` 时两条流可以同时进行。中途中断或关闭其中一个客户端只会取消那一个
请求：另一条流仍会以 `data: [DONE]` 正常结束，两个实例在 `/v1/models` 中仍是 `loaded:true`、在
`plinth instance list --json` 中仍是 `running`，被中断的别名也能再次应答。停止整个实例是另一件事：
`plinth instance stop <别名>` 会把它的 id 置为 `loaded:false`，正在从它接收的 SSE 流可能中途结束而没有
`data: [DONE]`——不要把这种结果当作完整回复；503 `instance_not_running` 只用于停机后新发起的指名请求。
另一条流可以继续、另一个实例保持运行；需要时用 `plinth instance start <别名>` 单独启动它。不要用 `plinth stop` 取消单个
请求——它会停掉整个网关。
流式命令与恢复检查见 `docs/cli-for-agents.md`；这些步骤针对上面的本地 llama.cpp 实例，不代表所有引擎。

**聊天和嵌入同时使用。** 同一个网关里已经加载的独立 embedding 实例（llama.cpp 示例中其定义启用了
`launch.embedding: true`）可以在两条聊天流运行时处理 `/v1/embeddings`。从 `GET /v1/models` 取出它的实际 `id`
（它的 `alias`，或可选的 `model_alias`）填进 `model`。记录的检查在两条聊天流仍活跃时向同一个网关发送了这个请求：

    curl -s "$GATEWAY_URL/v1/embeddings" -H 'Content-Type: application/json' \
      -d '{"model":"embed","input":"Plinth three-way overlap check"}'

`GATEWAY_URL` 用 `plinth serve --instances` 打印的基地址。200 JSON 响应的向量在 `data[0].embedding`，响应的 `model`
标明路由到的实例；向量长度由模型自己决定——记录的检查中 EmbeddingGemma Q3_K 是 768 维，不是其他模型的固定值。两路
聊天流仍在输出时，`/v1/models` 中三个实例的 id 都保持 `loaded:true`，两路聊天继续收到 `[DONE]`。同时加载只是共驻；
真正的并发是在这两条聊天流活跃期间发出这条嵌入请求。是否支持以及向量维度都取决于引擎和模型：这些步骤只覆盖上面的
本地 llama.cpp CPU 实例，不代表所有引擎或 GPU，也不承诺速度或自主编排。

**模型 ID 或端点用错。** `GET /v1/models` 里的 `loaded:true` 只说明实例已加载，不保证该模型支持你调用的端点。按用途选择
实际 `id`——聊天实例用于 `/v1/chat/completions`，embedding 实例用于 `/v1/embeddings`——并填进 `model`。如果网关返回明确
错误，先对照 `/v1/models` 和实例配置的用途核对 `model` id 与端点，然后在同一网关用修正后的组合重试。在这两次明确
指定 ID 的实测中，请求没有被自动转给另一个实例；不承诺内部别名或下游响应里的 ID 保持不变。在记录的官方 v0.2.0 本地
llama.cpp CPU 检查中，把 embedding ID 用在 chat 得到 HTTP 500
`server_error`，把聊天 ID 用在 `/v1/embeddings` 得到 HTTP 501 `not_supported_error`——这些只是已验证实例上的示例，
不是通用状态码；错误文本、重试行为和恢复方式取决于引擎/模型，也不承诺自动修复。

**同一模型文件，两个实例 ID。** 两份定义可以指向同一模型文件但使用不同的别名/model_alias。在记录的官方 v0.2.0
本地 llama.cpp CPU 检查中，`alpha`/`alpha-chat` 和 `beta`/`beta-chat` 从同一个文件同时启动；`/v1/models` 列出全部四个
ID 且都 `loaded:true`——请求时从那里选择对应实例 ID——显式请求分别返回 `alpha-chat` 或 `beta-chat` 响应模型，指标也分别
归属 `alpha` 或 `beta`。执行 `plinth instance stop alpha` 后，点名 `alpha`/`alpha-chat` 的请求返回 503
`instance_not_running`、alias `alpha`，不会
自动改投 `beta`；`beta`/`beta-chat` 继续应答。读取同一个文件并不表示它们共用内存或零额外资源：它们是两个独立引擎
进程/端口，各有自己的内存与上下文开销。这仅覆盖官方 v0.2.0 本地 llama.cpp CPU，不保证 GPU 或其他引擎。

**正常重启网关。** 用非默认库时，每条 `plinth instance` 命令都要带同一个 `--library <目录>`（或设置
`PLINTH_LIBRARY`）；`plinth stop` 不读库，而是用 `--url` 指向同一个网关。先正常停止每个实例，再停止网关：
`plinth instance stop alpha --library <目录>`、`plinth instance stop beta --library <目录>`、
`plinth stop --url http://127.0.0.1:<网关端口>`。然后在终端前台运行
`plinth serve --instances --library <目录> --listen 127.0.0.1:<网关端口>`，后续命令另开终端执行。手动启动任何
实例之前先看 `/v1/models`：同库重启后定义和别名仍然列出，`alpha`、`alpha-chat`、`beta`、`beta-chat` 全部
`loaded:false`；点名这些 ID 的请求返回 503 `instance_not_running`，alias 分别对应 `alpha` 或 `beta`，不会被
路由到另一个实例。然后只启动一个实例：`plinth instance start alpha --library <目录>`。在记录的官方 v0.2.0
本地 llama.cpp CPU 检查中，`alpha`/`alpha-chat` 变为 `loaded:true` 并能应答，而 `beta`/`beta-chat` 仍为
`loaded:false`、`beta` 仍停止（请求返回 503、alias `beta`）。这仅覆盖上面的“先停全部实例、再停网关、同库重启”
正常情况，不代表运行中重启网关、崩溃恢复或其他引擎的自动行为。

## 局域网访问与管理页面（0.1.7，0.1.8 起可管理）

局域网访问仍然默认关闭，现在只有一个开关，而且**默认不需要密钥**：这是负责人为 0.1.7 定的方向——在自己的局域网里管理和调用 Plinth 应该像打开一个网址一样简单。这是有意为之的便利模式，不是遗漏，应用在开关旁边会明确写出来。

**打开方式**：设置 → “让其他设备使用”。然后在同一个私有网络里的任何设备上：

```text
接口地址：   http://<这台电脑的局域网 IP>:17870/v1
管理页面：   http://<这台电脑的局域网 IP>:17870/admin
```

应用会把两个地址都列出来，带复制按钮，并显示谁连过（IP、最后一次请求）。哪些来源会被接受：

| 来源 | 无需密钥模式（默认） | 打开“要求密钥”（0.1.6 的规则） |
| --- | --- | --- |
| `127.0.0.1` / `::1` | 总是可用，不需要密钥 | `/v1` 用访问密钥，`/plinth/v1` 用管理密钥 |
| 私有局域网：`10/8`、`172.16/12`、`192.168/16`、IPv6 ULA `fc00::/7`、链路本地 `fe80::/10` | 不需要密钥，`/v1` 和 `/plinth/v1` 都一样 | `/v1` 用访问密钥；`/plinth/v1` 还要打开远程管理并用它自己的管理密钥 |
| 其他来源（公网地址） | 403 拒绝 | 403 拒绝 |

所以即使网关绑定在 `0.0.0.0`，暴露到公网的机器也不会提供服务：只接受私有来源地址。**Tailscale 等 CGNAT 地址（`100.64/10`）不在这个范围里**，同样会被拒绝；应用和 `/admin` 列出的地址都是网关真正会接受的。改东西的请求（POST/PUT/PATCH/DELETE）还必须以这台电脑的地址作为 `Host`，浏览器的 `Origin` 也要和它或应用自己的来源一致；这是挡 DNS 重绑定 / CSRF 的检查，无需密钥模式下也一直开着。**如果在前面放反向代理，必须保留原始的 `Host` 头**，否则所有改东西的请求都会被拒绝。

**风险，直说**：不需要密钥时，局域网里任何能打开这个地址的人都能调用接口、加载 / 切换 / 停止模型，也能在 `/admin` 里改局域网开关。只在信任的网络里用（家里、自己的办公室），不要在公共 Wi-Fi 上用。需要限制时打开“要求密钥”就回到 0.1.6 的行为；访问密钥仍然只存在操作系统的凭据库里。

`/admin` 页面由网关自己提供，中英双语，无需密钥模式下打开就能用；要求密钥时会提示输入管理密钥。0.1.8 起它是完整的管理面，不只是状态页（[#207](https://github.com/Scorp1o117/plinth/pull/207)）：登录会把管理密钥换成服务端会话 Cookie（HttpOnly、SameSite=Strict、HTTPS 下 Secure）和 CSRF 令牌，密钥本身从不进浏览器；按地址限流，5 分钟内错 5 次就锁定；每个动作追加一条审计（时间、动作、模型、客户端地址、调用方是怎么被放行的）。页面显示状态（运行中的模型、端口、运行时间、连过的设备、每张卡的显存、上下文占用、prefill/decode 速度、最近请求与审计日志）、模型列表和切换 / 停止动作，能改应用也管的设置（模型库文件夹、新加载的默认引擎、代理、来源顺序与地址、GitHub 镜像、局域网开关与端口、更新模式与地址，以及只写不读的密钥，由网关逐项校验、读出时脱敏），并列出已装的引擎构建，可检查 / 更新 / 回滚。页面不显示任何密钥，不能浏览文件，也不能执行命令。局域网模式**关闭**时，页面在这台电脑上可以看，但要等到有能写设置的程序的会话才能用：这台电脑上的程序改东西仍然需要本机管理令牌，而令牌只有桌面应用有。

## 推理引擎

四套引擎都直接列出、可以直接启动，安装包里不带任何引擎。每个包都按这台电脑的显卡按需下载，并核对官方的 SHA-256。

| 引擎 | 上游 | 读取什么 | 在哪运行 |
| --- | --- | --- | --- |
| **llama.cpp** | [ggml-org/llama.cpp](https://github.com/ggml-org/llama.cpp) | 直接读 GGUF，不需要转换 | Windows 与 Linux：CPU、Vulkan 或 CUDA 12/13 版；推荐顺序里永远是最后一项 |
| **Strata** | [Niko1221/Strata](https://github.com/Niko1221/Strata) | 原生 `.strata` 包，转换一次（目前是 Qwen4-35B-A3B） | NVIDIA CUDA 12（Pascal、Volta，或驱动低于 580）与 CUDA 13、AMD HIP（RX 6000 / 7000 / 9000）、Intel Arc Battlemage G31 SYCL |
| **PolyStrata** | [simplexai-labs/PolyStrata](https://github.com/simplexai-labs/PolyStrata) | 双分片 GGUF 原地读取，不需要转换 | NVIDIA CUDA 13、AMD HIP（RDNA 1-4 与核显，例如 Strix Halo） |
| **Basalt** | [jesdga95/basalt](https://github.com/jesdga95/basalt) | 原生 `.basalt` 包；普通 GGUF 要先转换，也就是 Basalt 自己说的那条更慢的路 | 只跑 RTX 50（Blackwell）；已验证官方 v0.7.1，Plinth 不锁版本，其他版本或自行构建的也能导入并启动 |

### Plinth 按哪张显卡推荐哪个引擎

顺序是一张按显卡档位排的表；某个引擎对这个模型一条路都没有时，它自己的判断会把这行去掉。`--engine` 永远压过这个顺序。

| 显卡 | 顺序 |
| --- | --- |
| RTX 50（Blackwell），普通 GGUF | PolyStrata → Strata → Basalt → llama.cpp |
| RTX 50，Basalt 原生包 | Basalt |
| RTX 30 / 40（Ampere、Ada） | PolyStrata → Strata → llama.cpp |
| RTX 20 / GTX 16（Turing） | Strata → PolyStrata → llama.cpp |
| GTX 10 / V100（Pascal、Volta），或驱动低于 CUDA 13 的下限 | Strata（CUDA 12）→ llama.cpp（PolyStrata 会列出，但注明没有对应的包） |
| AMD RDNA 3、RDNA 4 与 Strix Halo | Strata → PolyStrata → llama.cpp |
| AMD RDNA 2（RX 6000） | llama.cpp → Strata → PolyStrata |
| AMD RDNA 1（RX 5000） | PolyStrata → llama.cpp（Strata 会列出，但注明没有对应的包） |
| Intel Arc Battlemage G31 | Strata（SYCL）→ llama.cpp；其他 Arc 显卡由 llama.cpp 领跑 |
| 没有受支持的显卡，或只用 CPU | llama.cpp |

只有一台 RTX 5070 Ti 16 GB 真跑过，用的是 SC117 文件集里的 Qwen4-35B-A3B。AMD、Intel 和 CUDA 12 的包只在这里做到下载、校验和解压，没有在对应显卡上跑过，每张模型卡上都会照实说明。其他模型会先给出警告，由引擎决定能不能跑，跑不了时直接显示引擎自己的报错。

## 给 Agent 用

Windows 上 `plinth.exe` 装在应用旁边（默认 `%LOCALAPPDATA%\Plinth`；设置里有「把 plinth 加入我的 PATH」，默认关闭，只改当前用户的 PATH）；Linux 的 deb 把它装到 `/usr/bin/plinth`，AppImage 把它放在包内的 `usr/bin/plinth`。它是给脚本和编程 Agent 准备的：没有命令读 stdin，输出为英文，`--json` 是全局参数（`PLINTH_JSON=1` 对整个会话生效）。

- 加 `--json` 时，stdout 是**一个 JSON 对象**，带 `"schema": 1`；会一直运行下去的命令（`run`、`serve`、`gateway`、`quickstart`、`metrics live`）则是一行一个对象，每行有 `"event"` 名字。
- 失败时 stderr 是一个对象，stdout 什么都不输出，例如 `{"schema":1,"error":{"code":"model_not_found","params":{"id":"x"},"message":"no model \"x\" in the library"}}`。
- 退出码就是结论：

| 退出码 | 含义 |
| ---: | --- |
| 0 | 完成 |
| 1 | 出错；加 `--json` 时原因在 stderr |
| 2 | 检查没过：指纹过期、文件损坏或哈希不符、模型放不下、某个守护条件拒绝 |
| 3 | 找不到：没有这个模型、文件、对象或仓库；那个地址上没有服务在答 |
| 4 | 因为引擎或模型正在运行或加载而拒绝 |
| 5 | 工作完成前被取消 |
| 6 | 引擎更新失败；旧版本还在用 |
| 64 | 用法错误 |

```powershell
$plinth = Join-Path (Get-ItemProperty 'HKCU:\Software\SC117\Plinth').'(default)' 'plinth.exe'
& $plinth hub probe Qwen/Qwen3-0.6B-GGUF --quick --json    # 只看文件头判断能不能跑，退出 0
& $plinth models fit <模型> --json                          # 退出 0 放得下，2 放不下
& $plinth download <仓库> <文件> --dry-run --json            # 问一次会写多少，什么都不写
& $plinth download <仓库> <文件> --modelscope-endpoint https://modelscope.cn  # 按设置的来源顺序下载
& $plinth run <模型.gguf> --json                            # ready 那一行带 api_base 和 model
```

完整契约（每条命令打印什么、会写什么、守着哪条线）见 [docs/cli-for-agents.md](docs/cli-for-agents.md)，现成的 Agent skill 在 [skills/plinth-cli](skills/plinth-cli/SKILL.md)。

## 从源码构建

Windows 上需要 Windows 10 或 11 x64、Rust 1.85 或更新的版本（MSVC 工具链，`x86_64-pc-windows-msvc`）、带 Windows SDK 的 Visual Studio Build Tools；Node.js 只有桌面端的工具会用到。

```powershell
cargo test --workspace
cargo build --release -p plinth-cli                      # target\release\plinth.exe
cargo build -p plinth-desktop --features custom-protocol # 带界面的调试版桌面应用
```

Linux 上（支持下限 Ubuntu 24.04+）需要 Rust 1.85 或更新版本、给 Tauri CLI 用的 Node.js，以及 Tauri 2 的系统库：

```bash
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev libappindicator3-dev librsvg2-dev patchelf
cd crates/plinth-desktop && npm ci   # 用 lockfile 装的 Tauri CLI，版本不会漂
cargo test --workspace
cargo build --release -p plinth-cli                      # target/release/plinth
cargo build -p plinth-desktop --features custom-protocol # 带界面的调试版桌面应用
```

安装包（NSIS，带更新签名）从 `crates/plinth-desktop` 构建；`pwsh scripts\release-build.ps1` 会先构建 `plinth.exe`，再用同一个提交构建应用，需要更新用的私钥（见文件头）。Linux 安装包走同样的步骤，写在 `.github/workflows/linux-package.yml` 里（`tauri build --bundles deb,appimage --config tauri.linux.json`，不需要签名私钥，在固定的 `ubuntu-24.04` runner 上构建，所以包只要求 glibc 2.39，不会要更新的）。`scripts\msvc-env.ps1` 是维护者用的便携工具链辅助脚本，正常装了 Rust 和 Build Tools 就不需要。`crates/plinth-desktop/tools` 里的验证脚本写进 `PLINTH_WORK` 指定的工作目录（默认是检出目录的上一级）。应用从哪里检查更新、链接指向哪里，都写在 `crates/plinth-desktop/release-config.env`。

## 系统要求与现阶段说明

- **Windows 10/11 x64 与 Ubuntu 24.04 x86_64 是经测试的平台；其他发行版和裸机 Linux 还没跑过**，没有 macOS 构建。Linux 要求 glibc 2.39 或更新（Ubuntu 24.04+、Debian 13+；Debian 12 及更早跑不了这个构建）。推荐 NVIDIA CUDA 显卡；AMD、Intel 和只用 CPU 的机器通过 llama.cpp 和各引擎自己的包运行。
- **Windows 安装包没有 Authenticode 签名。** 首次运行时 SmartScreen 可能提示风险，请先核对发布页上的 SHA-256。Windows 应用内更新会验证安装包签名。应用更新清单和引擎清单分别使用独立的签名密钥。
- **引擎按需下载，不随安装包分发。** 三套专用引擎只在一个模型家族、一台电脑上真跑过；其他模型会先警告，由引擎决定。Basalt 上的 GGUF 要先转换（约 37 GB，你确认后才会开始，比原生包慢），Strata 目前的一次转换约 25 GB、约 60 分钟。
- **PolyStrata 会把约 11.5 GB 的逐层表映射进内存。** 空闲内存比验证时少时它会从磁盘分页，加载会变慢；Plinth 只提示不拦启动。
- **双卡的 Strata 启动可能把上下文算到模型的训练窗口之外。** 验证用的 Qwen4-35B-A3B GGUF 自己声明 1,048,576 token，Plinth 也只封顶到这里，而 Strata 在不传 rope 缩放时把 262144 当作训练窗口，所以两张卡算出的 `--max-context 563456` 会让引擎警告；把上下文收进训练窗口，或者传 `--rope-scaling yarn --rope-scale 2.15`，是 Strata 的后续工作，0.1.8 还没做。
- **`nvfp4` 对话缓存只给 PolyStrata，也没有 MXFP8 缓存选项。** 缓存列表现在是 `f16`、`q8_0`、`q4_0` 和 `nvfp4`；计划会按名字拒绝 Strata 和 llama.cpp 用 `nvfp4`，而且能不能用由有这种格式的引擎结合模型和显卡决定。`nvfp4`（#216）只做了代码测试、没在真机上运行，0.1.8 也不提供 MXFP8 缓存。
- **Windows 和 Linux 都有单实例保护。** 同一数据目录只运行一个 Plinth 桌面应用。该应用可以管理多个引擎实例。
- **估算就是估算。** 显存、加载进度和非实时速度都是从这台电脑和文件头算出来的，界面上会标明。下载暂不支持限速。

## 常见问题

**引擎起不来：Windows 提示“应用程序控制策略已阻止此文件”，并带 `os error 4551`。**

Plinth 的引擎都是未签名的构建，而 Windows 的安全策略会拒绝启动它无法确认可信的程序：**智能应用控制**开着或在评估模式里、机器或管理员开启的 **WDAC**/**AppLocker** 策略，或者把下载当成病毒的杀毒软件。被拦的是引擎二进制，不是模型、下载或者 Plinth 本身：文件已经在磁盘上并通过了校验，是 `CreateProcess` 拒绝运行它。现在 Plinth 会在报错里直接说明（“Windows 拦下了引擎”，并给出被拦的路径），启动前也会在引擎卡片和准备页提示。任选一种处理：到**Windows 安全中心 → 应用和浏览器控制 → 智能应用控制**把它关掉（关掉后不重装 Windows 就打不开，评估模式是中间的选项）；如果你管理 **WDAC**（App Control for Business）或 **AppLocker** 策略，在那条策略里给 `engines` 目录加一条允许规则——智能应用控制本身没有允许列表，只有开、评估、关三种状态，家庭版 Windows 也没有策略编辑器，所以对它没有可以加规则的地方；或者把模型库换到别的盘（设置 → 存储），让引擎装在策略不覆盖的位置。自己确认状态可以运行 `Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\CI\Policy' VerifiedAndReputablePolicyState`：`0` 是关闭，`1` 是开启，`2` 是评估模式。

## 隐私与安全

- **零遥测。** 没有埋点、没有账号、没有崩溃上报。Plinth 只为模型访问 Hugging Face、为更新访问 GitHub，其余不连。
- **远程访问默认关闭。** 打开后通过局域网明文 HTTP 提供服务。0.1.7 带来的便利模式 0.1.8 继续保留：私有局域网地址**默认不需要密钥**（就是上面的便利模式）；打开“要求密钥”就回到 0.1.6 的访问密钥 + 管理密钥。两种方式都只接受私有来源地址，改东西的请求都会检查 `Host`/`Origin`。跨不可信网络仍然建议用 VPN 或其他加密链路。远程自动加载仍然单独默认关闭。
- **密钥只留在操作系统的凭据库里，不写进设置文件。** Windows 上 Hugging Face Token 和网关密钥存在 Windows 凭据管理器；Linux 上存在数据目录下只有当前用户可读的文件里（0600，目录 0700）。旧版本留下的明文值在两个平台都会迁移并清除。
- **反馈先给你看预览。** 诊断包会按你的密钥和用户文件夹脱敏，引擎原始日志默认不附带，你确认之后才会打开浏览器。

## 仓库里有什么

| 路径 | 内容 |
| --- | --- |
| `crates/plinth-core` | 内容寻址文件库、模型清单、构建指纹 |
| `crates/plinth-hub` | 只读文件列表和 GGUF / safetensors 文件头判断 Hugging Face 模型：兼容性、显存估算、量化 |
| `crates/plinth-runtime` | 硬件信息、断点续传下载器、数据目录与设置 |
| `crates/plinth-engines` | 引擎适配、进程托管、统一本机网关、引擎更新 |
| `crates/plinth-cli` | `plinth.exe`，给人也给 Agent 用的命令行 |
| `crates/plinth-desktop` | Tauri 2 桌面应用（纯 HTML、CSS 和 ES 模块，不用前端框架） |
| `site/` | 静态网站，<https://plinth.sc117.org/> |
| `docs/` | 架构说明、命令行契约、发布说明 |
| `docs/roadmap.md` | 版本文档：已发布版本、下一版本计划、推迟事项与已知限制 |
| [`docs/byok-chat-guide.md`](docs/byok-chat-guide.md) | 在 Plinth 中使用自带 API 密钥；其中选入上一轮问答的章节尚未发布 |
| `design/` | 令牌、图标、品牌标记、模拟图 |

## 许可证

Apache License 2.0，见 [LICENSE](LICENSE) 和 [NOTICE](NOTICE)。Copyright 2026 SC117。安全问题请按 [SECURITY.md](SECURITY.md) 私下报告，不要开公开 issue。

## 致谢

Plinth 是架在别人的引擎上的，它们的许可和文档随它们自己走：[llama.cpp](https://github.com/ggml-org/llama.cpp)、[Strata](https://github.com/Niko1221/Strata)、[PolyStrata](https://github.com/simplexai-labs/PolyStrata) 和 [Basalt](https://github.com/jesdga95/basalt)。验证用的 Qwen4-35B-A3B 文件集来自 SC117 的 Hugging Face：<https://huggingface.co/SC117>。界面字体是 Resource Han Rounded（SIL Open Font License 1.1，`crates/plinth-desktop/ui/fonts/OFL.txt`）；第三方 Rust crate 列在 `crates/plinth-desktop/licenses/THIRD-PARTY-NOTICES.txt`，安装包的 `licenses` 文件夹里也有同一份声明。

---

<sub>这个 README 是简体中文。同样的内容在英文版 [README.md](README.md)。</sub>
