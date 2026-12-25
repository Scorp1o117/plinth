# 安装、系统要求和已知限制

[English](install.md) · [README](../README.zh-CN.md)

## Windows

下载 [Windows 安装包](https://plinth.sc117.org/download/windows/) 并运行。它装在当前用户的 `%LOCALAPPDATA%\Plinth`，不会弹管理员权限。安装包还没有 Windows 代码签名，SmartScreen 会提示：先核对发布页上的 SHA-256，再点「更多信息 → 仍要运行」。

如果你已经把分片 GGUF 手动放进模型库（`models/local/<模型>/`），桌面端模型列表可能不显示它，导入对话框也会拒绝已在模型库内的文件夹。[手动放入的分片 GGUF：用显式路径做只读预览](hand-placed-model-preview.md) 说明如何用 `plinth run <第一片> --dry-run` 检查它，而不移动、复制或登记文件，也不改变模型列表（包含带空格的引号路径和标准分片名示例）。

## Linux

Linux 包在固定的 `ubuntu-24.04` runner 上构建：**.deb** 面向 Debian / Ubuntu 及其衍生发行版，**AppImage** 面向其他发行版。直达下载：[.deb](https://plinth.sc117.org/download/deb/) · [AppImage](https://plinth.sc117.org/download/appimage/)。

在下载目录中执行对应命令。将下方的 `VERSION` 替换为下载文件名中的版本号。

```bash
sudo apt install ./Plinth_VERSION_amd64.deb   # 会装上运行时依赖，包括 WebKitGTK
```

```bash
chmod +x Plinth_VERSION_amd64.AppImage && ./Plinth_VERSION_amd64.AppImage
```

两个包都要求 glibc 2.39 或更新——Ubuntu 24.04+ 或 Debian 13+；Debian 12 及更早跑不了这个构建。deb 里声明了 WebKitGTK 4.1 的运行时库（`libwebkit2gtk-4.1-0`，以及 GTK 3 与 libsoup 3），GTK 3 写成 `libgtk-3-0t64 | libgtk-3-0`，所以 Ubuntu 24.04（那里的包名是 `libgtk-3-0t64`）和老名字的发行版 `apt` 都能解析；AppImage 自带所需库，包括与显卡厂商无关的 GL/EGL 分发库 `libEGL.so.1`、`libGL.so.1`、`libGLX.so.0`、`libGLdispatch.so.0`，所以 host 没装 `libegl1` 也能启动，但在系统库版本差得远的发行版上仍可能起不来。AppImage 也把命令行放在 `usr/bin/plinth`，在应用及其子进程看到的 PATH 里排在最前，所以在它的环境里 `plinth --version` 可以直接用；deb 把同一个命令装在 `/usr/bin/plinth`。系统没有 FUSE 时 AppImage 没法直接挂载运行：用 `./Plinth_VERSION_amd64.AppImage --appimage-extract-and-run`，或者 `--appimage-extract` 后跑 `squashfs-root/AppRun`。引擎目录带 Linux 包了（llama.cpp、Strata 的 CUDA 和 AMD HIP 版、PolyStrata 和 Basalt 的 CUDA 版），显卡从 `/sys/class/drm` 读。

此前的 Linux 测试是在 WSL2 的 Ubuntu 24.04、RTX 4080 SUPER 上做的，项目有：release 构建、`plinth hw` 硬件识别、llama.cpp CUDA 冒烟（6/6）、deb 安装加桌面首屏、AppImage 解包加桌面。其他发行版和裸机 Linux 还没跑过，Strata 和 Basalt 在 Linux 上能不能启动还不能保证。这些包没有签名。从 0.1.7 起应用自己更新它们：AppImage 下载新版本、核对 `latest.json` 里的 SHA-256 和文件大小后替换自身，不需要 root；deb 安装会下载新包并显示 `sudo apt install ./Plinth_<version>_amd64.deb` 命令给你执行（Plinth 不会运行 `sudo`）。0.1.8 起清单也可以经镜像到达，旁边带一个独立的 `latest.json.minisig`，来源按顺序尝试。0.1.9 要求清单签名有效（见 [update-channel.md](update-channel.md)）。Windows 上仍以安装包为正式支持的路径。细节与限制见 [linux-updates.md](linux-updates.md)。

## 系统要求和已知限制

- **Windows 10/11 x64 与 Ubuntu 24.04 x86_64 是经测试的平台；其他发行版和裸机 Linux 还没跑过**，没有 macOS 构建。Linux 要求 glibc 2.39 或更新（Ubuntu 24.04+、Debian 13+；Debian 12 及更早跑不了这个构建）。推荐 NVIDIA CUDA 显卡；AMD、Intel 和只用 CPU 的机器通过 llama.cpp 和各引擎自己的包运行。
- **Windows 安装包没有 Authenticode 签名。** 首次运行时 SmartScreen 可能提示风险，请先核对发布页上的 SHA-256。Windows 应用内更新会验证安装包签名。应用更新清单和引擎清单分别使用独立的签名密钥。
- **引擎按需下载，不随安装包分发。** 三套专用引擎只在一个模型家族、一台电脑上真跑过；其他模型会先警告，由引擎决定。Basalt 上的 GGUF 要先转换（约 37 GB，你确认后才会开始，比原生包慢），Strata 目前的一次转换约 25 GB、约 60 分钟。
- **PolyStrata 会把约 11.5 GB 的逐层表映射进内存。** 空闲内存比验证时少时它会从磁盘分页，加载会变慢；Plinth 只提示不拦启动。
- **双卡的 Strata 启动可能把上下文算到模型的训练窗口之外。** 验证用的 Qwen4-35B-A3B GGUF 自己声明 1,048,576 token，Plinth 也只封顶到这里，而 Strata 在不传 rope 缩放时把 262144 当作训练窗口，所以两张卡算出的 `--max-context 563456` 会让引擎警告；把上下文收进训练窗口，或者传 `--rope-scaling yarn --rope-scale 2.15`，是 Strata 的后续工作，截至 0.1.8 还没做。
- **`nvfp4` 对话缓存可用于 PolyStrata 和 Basalt，没有 MXFP8 缓存选项。** 缓存列表是 `f16`、`q8_0`、`q4_0` 和 `nvfp4`；计划会按名字拒绝 Strata 和 llama.cpp 用 `nvfp4`，而且能不能用由有这种格式的引擎结合模型和显卡决定。`nvfp4`（#216）只做了代码测试，没有在真机上测过。
- **Windows 和 Linux 都有单实例保护。** 同一数据目录只运行一个 Plinth 桌面应用。该应用可以管理多个引擎实例。
- **估算就是估算。** 显存、加载进度和非实时速度都是从这台电脑和文件头算出来的，界面上会标明。下载暂不支持限速。

## 引擎起不来

**引擎起不来：Windows 提示“应用程序控制策略已阻止此文件”，并带 `os error 4551`。**

Plinth 的引擎都是未签名的构建，而 Windows 的安全策略会拒绝启动它无法确认可信的程序：**智能应用控制**开着或在评估模式里、机器或管理员开启的 **WDAC**/**AppLocker** 策略，或者把下载当成病毒的杀毒软件。被拦的是引擎二进制，不是模型、下载或者 Plinth 本身：文件已经在磁盘上并通过了校验，是 `CreateProcess` 拒绝运行它。现在 Plinth 会在报错里直接说明（“Windows 拦下了引擎”，并给出被拦的路径），启动前也会在引擎卡片和准备页提示。任选一种处理：到**Windows 安全中心 → 应用和浏览器控制 → 智能应用控制**把它关掉（关掉后不重装 Windows 就打不开，评估模式是中间的选项）；如果你管理 **WDAC**（App Control for Business）或 **AppLocker** 策略，在那条策略里给 `engines` 目录加一条允许规则——智能应用控制本身没有允许列表，只有开、评估、关三种状态，家庭版 Windows 也没有策略编辑器，所以对它没有可以加规则的地方；或者把模型库换到别的盘（设置 → 存储），让引擎装在策略不覆盖的位置。自己确认状态可以运行 `Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\CI\Policy' VerifiedAndReputablePolicyState`：`0` 是关闭，`1` 是开启，`2` 是评估模式。
