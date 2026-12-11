<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="site/assets/brand/plinth-app-slab-edge.svg">
  <img src="site/assets/brand/plinth-app-pebble.svg" alt="Plinth" width="96" height="96">
</picture>

# Plinth

**选好模型，交给 Plinth**

[English](README.md) | [简体中文](README.zh-CN.md)

[![最新版本](https://img.shields.io/github/v/release/Scorp1o117/plinth?label=%E7%89%88%E6%9C%AC&color=1C1D1E)](https://github.com/Scorp1o117/plinth/releases/latest) [![总下载量](https://img.shields.io/github/downloads/Scorp1o117/plinth/total?label=%E4%B8%8B%E8%BD%BD&color=1C1D1E)](https://github.com/Scorp1o117/plinth/releases) [![许可证](https://img.shields.io/github/license/Scorp1o117/plinth?label=%E8%AE%B8%E5%8F%AF%E8%AF%81&color=1C1D1E)](LICENSE) [![平台](https://img.shields.io/badge/%E5%B9%B3%E5%8F%B0-Windows%20%7C%20Linux-1C1D1E)](#系统要求与现阶段说明) [![主页](https://img.shields.io/badge/%E4%B8%BB%E9%A1%B5-plinth.sc117.org-1C1D1E)](https://plinth.sc117.org/)

### [下载 v0.1.9（Windows x64）](https://github.com/Scorp1o117/plinth/releases/download/v0.1.9/Plinth_0.1.9_x64-setup.exe) · [Linux x86_64：.deb](https://github.com/Scorp1o117/plinth/releases/download/v0.1.9/Plinth_0.1.9_amd64.deb) · [Linux x86_64：AppImage](https://github.com/Scorp1o117/plinth/releases/download/v0.1.9/Plinth_0.1.9_amd64.AppImage)

Windows x64 安装包 · Linux x86_64（Ubuntu 24.04+、Debian 13+；AppImage 直接运行需要 FUSE） · [发布页](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.9) · <sub>完整校验和见下方</sub>

| 文件 | 大小 | SHA-256 |
| --- | --- | --- |
| `Plinth_0.1.9_x64-setup.exe` | 18.8 MB | `72c092ead547711635b537bb6f53f0f353d151058b762bea73709e3e38fa8faf` |
| `Plinth_0.1.9_amd64.deb` | 20.9 MB | `eee563791cd3302d01710e11c5c76ab9c189c54ce07ef4f5a88fe66e66cc549a` |
| `Plinth_0.1.9_amd64.AppImage` | 101.1 MB | `624bd3d1804a9c8c964e24b52c94153c7d9a801587bb6475159765dfa12e2985` |

包本身没有代码签名，所以上面的 SHA-256 就是完整性校验。签名更新通道在 <https://plinth.sc117.org/updates/> 发布 `latest.json`、`latest.json.minisig` 和公钥 `latest.json.pub`；清单同时列出 Windows 与 Linux 的安装包，应用用这把公钥核对清单签名。

[主页](https://plinth.sc117.org/) · [Releases](https://github.com/Scorp1o117/plinth/releases) · [报告问题](https://github.com/Scorp1o117/plinth/issues/new/choose)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="site/assets/screenshots/workspace-zh-dark.png">
  <img src="site/assets/screenshots/workspace-zh-light.png" alt="Plinth 工作台：运行中的模型、显存占用、实时速度与固定本机接口地址" width="880">
</picture>

</div>

Plinth 是一个桌面应用加命令行，同时支持 Windows 10/11 x64 与 Linux x86_64（Ubuntu 24.04+、Debian 13+）：检测你的硬件，不用先下载整个模型就能判断 Hugging Face 上的模型能不能跑，下载文件，启动推理引擎，并给所有软件一个固定的本地地址 `http://127.0.0.1:17870/v1`（兼容 OpenAI，也兼容 Anthropic Messages，Claude Code 这类工具可以直接用）。Windows 安装包按当前用户安装，不需要管理员权限；Linux 的 deb 用 `apt` 系统级安装。界面支持简体中文和英文。

## 0.1.9 新增内容

0.1.9 只改了一件形状上的事：引擎实例变成一份放在模型库里的定义，两份定义可以同时在一个网关后面跑起来，而 0.1.7 的安装会迁移成其中的第一份。桌面端这个版本仍然保持原来的单模型流程。发布说明在 [v0.1.9 发布页](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.9)。

- **一份定义一个别名，两个实例共用一个网关。** `<library>/instances/<alias>.json`（`schema: 1`）写别名、模型引用（`sha256`，不是路径）、启动参数、`auto_load`、`keep_warm`、`restart` 和 `queue`；一个实例一个文件，所以两次启动不会互相改写同一条记录，读不出来的文件只让那一个别名失效并且永远不会被改写。`plinth instance list|show|create|remove|start|stop|restart|logs|migrate` 负责写定义和启停，而 `start|stop|restart` 问的是网关进程，因为引擎的子进程、端口和作业都属于它。用 `plinth serve --instances` 启动的网关按请求里的 `model` 分流 `/v1`（去掉首尾空白后按大小写不敏感的精确匹配），`/i/<alias>/v1` 由路径定住实例，`/v1/models` 只列出真能路由的 ID；不认识的名字得到 `404 model_not_found` 并列出已知 ID，而不是去猜；两份记录抢同一个 ID 是 `409 instance_alias_conflict`，那个 ID 被去掉，两个实例的其他 ID 照常路由。
- **发布闸门与记录点名的卡。** `running` 只有在健康回答、被内核证实的端口归属（内核自己回答谁在监听，再和子进程的作业或进程组比对）以及契约声明的预热之后才会发布；证不了的端口重试一次后以 `instance_port_unowned` 失败，收掉进程树、释放预留，另一个实例的路由、端口和队列完全不受影响。启动会通过构建自己的 `--list-devices` 问出设备集合并按构建文件缓存，传对应的 `--device` 参数，所以两个 `devices` 不同的实例坐在各自记录点名的卡上。
- **生命周期。** `stop` 先执行引擎自己的停止方案，然后收掉整个作业/进程组，确认作业已空，最后才释放端口和模型的文件锁；进程不退出的停止是带 `cleanup` 的 `failed`。崩溃会留下引擎自己最后那行错误、退出码和运行目录，`restart.mode`（默认 `no`，或 `on_failure`）按 5/20/60 秒退避重启**同一次**启动并且次数有上限。失败的启动会把引擎自己那行源话写进记录，所以 `plinth instance show`/`list` 说得清为什么。
- **模型就是一个哈希。** 启动按顺序解析记录里的 `sha256`——内容库，然后 `model.library_id` 点名的文件对照 `derived/.model-digests.json`，再然后是一次同时写摘要的哈希。内容不是记录里的哈希就是任何子进程出现之前的 `instance_model_mismatch`，记录永远不会被改指向现场那个文件。
- **0.1.7 迁移只写一次 `default`。** 更新后的第一次启动把 `settings.json`、`desktop-ui.json` 和 `autoload.json` 复制到 `<library>/instances/backup-<stamp>/`，再写 `<library>/instances/default.json`；这个文件在不在就是全部的判断，0.1.x 的文件一个都不改、不搬、不删，`model_alias` 带上旧客户端的名字，`/plinth/v1/models/load`、`/plinth/v1/stop`、`/health` 和 `/plinth/status` 保持原来的形状并驱动 `default`。没有定义时什么都没变。
- **运行管理页面。** `#/instances` 列出每份定义的别名、引擎构建和版本、模型、状态、端口，以及引擎说的最后一行，能启动、停止、重启一个，并显示日志尾部和运行目录。它还不能创建和删除，页面上也这么说。桌面端自己的 `/v1` 仍然服务工作区的模型，所以从这个页面启动的实例监听自己的回环端口。
- **0.1.9 里还有：** 只有一个 `engine.json` 读取器，Plinth 刚装好的 llama.cpp 构建现在能被 `installed_builds`、`plinth instance create` 和迁移看到（#179）；启动会绑定记录点名的卡，这两件事都是双实例验收跑出来的。

0.1.9 的已知限制：模型坐在别的卡上时，引擎也可能在 0 号卡上留一份很小的 CUDA 上下文；这个版本只有 llama.cpp 走引擎契约，别的引擎的实例以 `engine_unavailable` 拒绝；这个版本是按两个实例做的、也是按两个实例测的，没有实例间的调度，也不会按显存估算拒绝启动；页面里不能创建也不能删除；桌面端自己的聊天还没接到实例上；签名引擎清单尚未发布，内置的是测试密钥。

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

1. **安装。** 下载 [Plinth_0.1.9_x64-setup.exe](https://github.com/Scorp1o117/plinth/releases/download/v0.1.9/Plinth_0.1.9_x64-setup.exe) 并运行。它装在当前用户的 `%LOCALAPPDATA%\Plinth`，不会弹管理员权限。安装包还没有 Windows 代码签名，SmartScreen 会提示：先把它的 SHA-256 和发布页核对一遍——在那个没有签名的文件上，这个哈希就是完整性校验——再点「更多信息 → 仍要运行」。
2. **挑模型。** 打开「模型」搜索 Hugging Face，或者指着已有的模型文件夹导入。Plinth 只读文件头就会告诉你这台电脑能不能跑，再决定下不下；第一次打开时向导也会按这台电脑的档位推荐一个入门模型。
3. **启动并接入。** 在「工作台」按启动。Plinth 会下载这张显卡对应的引擎包、校验、启动，然后给出固定地址。把这个地址填进任何软件，或者直接用下面的片段。

### 在 Linux 上（x86_64）

0.1.9 的 Linux 包在固定的 `ubuntu-24.04` runner 上构建：**.deb** 面向 Debian / Ubuntu 及其衍生发行版，**AppImage** 面向其他发行版。直达下载：[`Plinth_0.1.9_amd64.deb`](https://github.com/Scorp1o117/plinth/releases/download/v0.1.9/Plinth_0.1.9_amd64.deb) · [`Plinth_0.1.9_amd64.AppImage`](https://github.com/Scorp1o117/plinth/releases/download/v0.1.9/Plinth_0.1.9_amd64.AppImage)。

```bash
sudo apt install ./Plinth_0.1.9_amd64.deb   # 会装上运行时依赖，包括 WebKitGTK
```

```bash
chmod +x Plinth_0.1.9_amd64.AppImage && ./Plinth_0.1.9_amd64.AppImage
```

两个包都要求 glibc 2.39 或更新——Ubuntu 24.04+ 或 Debian 13+；Debian 12 及更早跑不了这个构建。deb 里声明了 WebKitGTK 4.1 的运行时库（`libwebkit2gtk-4.1-0`，以及 GTK 3 与 libsoup 3），GTK 3 写成 `libgtk-3-0t64 | libgtk-3-0`，所以 Ubuntu 24.04（那里的包名是 `libgtk-3-0t64`）和老名字的发行版 `apt` 都能解析；AppImage 自带所需库，包括与显卡厂商无关的 GL/EGL 分发库 `libEGL.so.1`、`libGL.so.1`、`libGLX.so.0`、`libGLdispatch.so.0`，所以 host 没装 `libegl1` 也能启动，但在系统库版本差得远的发行版上仍可能起不来。AppImage 也把命令行放在 `usr/bin/plinth`，在应用及其子进程看到的 PATH 里排在最前，所以在它的环境里 `plinth --version` 可以直接用；deb 把同一个命令装在 `/usr/bin/plinth`。系统没有 FUSE 时 AppImage 没法直接挂载运行：用 `./Plinth_0.1.9_amd64.AppImage --appimage-extract-and-run`，或者 `--appimage-extract` 后跑 `squashfs-root/AppRun`。引擎目录带 Linux 包了（llama.cpp、Strata、PolyStrata 和 Basalt 的 CUDA 版），显卡从 `/sys/class/drm` 读。

已经验证过的：在 WSL2 的 Ubuntu 24.04 + RTX 4080 SUPER 上——release 构建、`plinth hw` 硬件识别、llama.cpp CUDA 冒烟（6/6）、deb 安装加桌面首屏、AppImage 解包加桌面。其他发行版和裸机 Linux 还没跑过，Strata/Basalt 在 Linux 上启动仍按「新功能」看待。这些包本身没有签名，所以发布页里的 SHA-256 就是完整性校验。从 0.1.7 起应用自己更新它们：AppImage 下载新版本、核对 `latest.json` 里的 SHA-256 和文件大小后替换自身，不需要 root；deb 安装会下载新包并显示 `sudo apt install ./Plinth_<version>_amd64.deb` 命令给你执行（Plinth 不会运行 `sudo`）。0.1.8 起清单也可以经镜像到达，旁边带一个独立的 `latest.json.minisig`，来源按顺序尝试；0.1.9 用发布在 <https://plinth.sc117.org/updates/latest.json.pub> 的公钥核对清单签名，签名对不上就停下（见 [docs/update-channel.md](docs/update-channel.md)）。Windows 上仍以安装包为正式支持的路径。细节与限制见 [docs/linux-updates.md](docs/linux-updates.md)。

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
- **安装包没有代码签名。** 第一次运行时 SmartScreen 会提示，请先核对 SHA-256 再继续——在这些没有签名的包上，这个哈希就是完整性校验。Linux 包同样没有签名。Windows 上的应用更新另有一套更新包签名；从 0.1.7 起 Linux 安装也能在应用内更新——AppImage 核对 `latest.json` 里的 SHA-256 和大小后替换自身，deb 只下载新包并给出 `sudo apt install` 命令（Plinth 不会运行 `sudo`）。从 0.1.8 起更新清单还会用独立的 `latest.json.minisig` 核对，并且可以来自镜像；公钥发布在 <https://plinth.sc117.org/updates/latest.json.pub>，签名对不上就停下。引擎更新会装 Plinth 有校验值的构建（内置在 Plinth 里、由签名引擎清单提供，或由 GitHub 官方接口发布），而且引擎的每个文件现在都走已配置的 GitHub 镜像；你导入的其他版本或自行构建的引擎同样能启动，只校核来源与完整性，不兼容时展示引擎自己的报错。签名引擎清单尚未发布、内置的是测试密钥，所以镜像无法为一个文件担保时，引擎更新仍回落到 `api.github.com`。
- **引擎按需下载，不随安装包分发。** 三套专用引擎只在一个模型家族、一台电脑上真跑过；其他模型会先警告，由引擎决定。Basalt 上的 GGUF 要先转换（约 37 GB，你确认后才会开始，比原生包慢），Strata 目前的一次转换约 25 GB、约 60 分钟。
- **PolyStrata 会把约 11.5 GB 的逐层表映射进内存。** 空闲内存比验证时少时它会从磁盘分页，加载会变慢；Plinth 只提示不拦启动。
- **双卡的 Strata 启动可能把上下文算到模型的训练窗口之外。** 验证用的 Qwen4-35B-A3B GGUF 自己声明 1,048,576 token，Plinth 也只封顶到这里，而 Strata 在不传 rope 缩放时把 262144 当作训练窗口，所以两张卡算出的 `--max-context 563456` 会让引擎警告；把上下文收进训练窗口，或者传 `--rope-scaling yarn --rope-scale 2.15`，是 Strata 的后续工作，0.1.8 还没做。
- **`nvfp4` 对话缓存只给 PolyStrata，也没有 MXFP8 缓存选项。** 缓存列表现在是 `f16`、`q8_0`、`q4_0` 和 `nvfp4`；计划会按名字拒绝 Strata 和 llama.cpp 用 `nvfp4`，而且能不能用由有这种格式的引擎结合模型和显卡决定。`nvfp4`（#216）只做了代码测试、没在真机上运行，0.1.8 也不提供 MXFP8 缓存。
- **单实例锁只在 Windows 生效。** Windows 上第二次启动会把第一个窗口叫到前面，而不是在 17870 端口上报错；Linux 上第二次启动仍是 0.1.7 的行为。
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
| `design/` | 令牌、图标、品牌标记、模拟图 |

## 许可证

Apache License 2.0，见 [LICENSE](LICENSE) 和 [NOTICE](NOTICE)。Copyright 2026 SC117。安全问题请按 [SECURITY.md](SECURITY.md) 私下报告，不要开公开 issue。

## 致谢

Plinth 是架在别人的引擎上的，它们的许可和文档随它们自己走：[llama.cpp](https://github.com/ggml-org/llama.cpp)、[Strata](https://github.com/Niko1221/Strata)、[PolyStrata](https://github.com/simplexai-labs/PolyStrata) 和 [Basalt](https://github.com/jesdga95/basalt)。验证用的 Qwen4-35B-A3B 文件集来自 SC117 的 Hugging Face：<https://huggingface.co/SC117>。界面字体是 Resource Han Rounded（SIL Open Font License 1.1，`crates/plinth-desktop/ui/fonts/OFL.txt`）；第三方 Rust crate 列在 `crates/plinth-desktop/licenses/THIRD-PARTY-NOTICES.txt`，安装包的 `licenses` 文件夹里也有同一份声明。

---

<sub>这个 README 是简体中文。同样的内容在英文版 [README.md](README.md)。</sub>
