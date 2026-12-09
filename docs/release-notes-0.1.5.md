# Plinth 0.1.5 发布说明 / Release notes

[English](#english) · [中文](#中文)

---

## English

### Download and checksums

- Repository: `https://github.com/Scorp1o117/plinth`
- Release: `https://github.com/Scorp1o117/plinth/releases/tag/v0.1.5`
- Windows installer: `Plinth_0.1.5_x64-setup.exe` (Windows x64, per-user install, no administrator rights)
- Linux package: `Plinth_0.1.5_amd64.deb` (Ubuntu 24.04 or newer and derivatives, x86_64; Debian 13+)
- Linux package: `Plinth_0.1.5_amd64.AppImage` (x86_64, runs without installing)
- Checksums are in the release. The installers are not code-signed; SmartScreen warns on first run on Windows.

Plinth 0.1.5 is the first release with a Linux build. There is no macOS build yet. Install it over 0.1.2 directly: your settings and models stay where they are.

### Linux (first release)

- **Packages.** The desktop app ships as a `.deb` and an AppImage for x86_64 Linux, built on Ubuntu 24.04 CI. The deb also installs the `plinth` command line at `/usr/bin/plinth`; the AppImage bundles it next to the app.
- **Engines.** The engine catalogs carry Linux packages now: llama.cpp (the pinned b12971 Ubuntu builds — CUDA 12.8, CUDA 13.5, CPU and Vulkan), Strata and PolyStrata CUDA builds, and Basalt's Linux tarball. Downloads are checked against their published SHA-256 digests and unpacked the same way as on Windows. Linux HIP and SYCL packages are not offered in this release.
- **Hardware.** GPU detection reads `/sys/class/drm` on Linux: AMD and Intel cards are named from their PCI ids, AMD VRAM sizes come from sysfs, and NVIDIA stays on `nvidia-smi`. A card Plinth does not know keeps its plain PCI name instead of being matched to a guessed package.
- **Install notes.** The deb declares its runtime dependencies (WebKitGTK 4.1, GTK 3, libsoup 3) and `apt` installs them with it. The AppImage needs FUSE to run directly; on a system without it, run `./Plinth_0.1.5_amd64.AppImage --appimage-extract-and-run` (if extraction is refused, `--appimage-extract` and run `squashfs-root/AppRun`). Both packages need **glibc 2.39 or newer** — Ubuntu 24.04+ and Debian 13+; Debian 12 and older are not supported by this build.
- **Limits of a first release.** The Linux build is new: it was verified on Ubuntu 24.04 under WSL2 with an RTX 4080 SUPER (release build, GPU detection, a llama.cpp CUDA smoke run, the .deb install and the desktop's first screen), but not yet on a bare-metal install or other distributions. Treat starting Strata and Basalt on Linux as best-effort. The in-app updater does not cover the Linux packages yet, so update a Linux install by downloading the new package. The packages are unsigned.

### Models and library

- **Native packs from Hugging Face.** A pinned link to a Strata or Basalt native pack imports as a model, with its PLE table and tokenizer companions beside it. A tree entry that is not a pack is skipped instead of breaking the card, and the disk budget does not follow junctions.
- **A parent folder imports as the models it holds.** Picking a folder that contains several models imports each one separately, one tick each, with its split shards and projector staying with it. A model's files stop at the next model below it, so importing a collection root no longer nests the child models inside a phantom parent or counts their bytes twice; the one-model import refuses a folder that holds a collection instead of collapsing it.
- **Split a models collection.** The same split can be applied to a collection already in the library.
- **Remove a model.** Every model in the library gets a remove action that says what goes, what stays and how much disk really comes back, with an optional "also send the source files to the Recycle Bin" (off by default, second confirmation, never a permanent delete). The CLI gets `plinth library remove`.
- **Engine folders.** Add a folder and Plinth lists the llama.cpp, Strata, PolyStrata and Basalt builds already on this PC, including a generic upstream Strata package and the official Basalt release zip; "Use this build" runs the same start-up test an update runs and makes the build active only if it passes. Nothing in your folder is moved or changed.
- **Model family icons.** Model cards, the detail dialog and library rows carry the family mark (Qwen, Llama, Gemma, and so on), mapped in one place with a neutral fallback.
- **The Basalt pack line is scoped.** The "published native pack" line now shows only on the card of the model that pack really holds; unrelated Basalt-capable cards stay quiet.
- **The published Basalt pack follows upstream.** The SC117 native pack was re-uploaded on 2026-12-08 (same name and size, MTP only); Plinth checks the new SHA-256 and still accepts the previous pack, and a hash mismatch now prints the file's real name, size and digest instead of a generic refusal.
- **Multimodal state.** Cards and library rows say whether a model takes pictures or is text-only, from the same facts the launch uses. A vision GGUF whose files hold no projector now warns on the prepare page instead of starting silently text-only, and offers to fetch the projector the repository ships; a native pack never warns, because its engine supplies vision itself.
- **PLE choice and shard names.** When a model has several PLE files you can choose which one it uses, saved per model. Split GGUF shards renamed by a downloader (with suffixes appended) are still paired with their model. A LoRA adapter file is refused as a model instead of being imported as weights.
- **Strata and Basalt release folders.** Engine folder discovery also recognises upstream Strata packages (checked against their own `engine-component.json`) and the official Basalt release layout, and lists a found-but-incomplete build with what is still missing instead of hiding it.

### Studio

- **Extra launch arguments that persist.** One field on the Parameters screen takes extra arguments for the engine launch — one argument per token, appended after everything Plinth passes, never through a shell — and they are saved with the model and its launch profiles. Each engine refuses what it cannot take, named before anything is built or started. The CLI takes the same as repeatable `plinth run --extra-arg`.
- **Context length as a number.** A numeric field above the slider, both bound to one value: type an exact trained length (32768, 262144) instead of dragging to it, clamped to the model's ceiling exactly like a dragged value, in run settings and saved profiles.
- **Prepare page.** Switching engines no longer races the plan: the page shows a real loading state with the buttons disabled, plan errors are shown instead of a frozen page, and a switch fires one plan. Choosing an offline catalog variant saves the real file name, so it still resolves after a reload. Plans use the quick probe for unpinned selections instead of waiting on full header reads, and the network proxy field shows a format example and validates the scheme.
- **Steadier engine list.** While an engine installs, the engine list no longer reorders under you, and progress ticks move the bar in place instead of rebuilding the page (which restarted every animation on the screen each poll).
- **A native pack's context ceiling.** A Basalt native pack no longer stops at 32768 tokens of context; the card and the plan use the ceiling the pack itself declares.

### Fixes

- **Five feedback bugs (#83).** Removing a model no longer reports failure after a successful removal. The tokens-per-second figure no longer explodes on a turn that starts with thinking chunks, because the generation clock now starts on the first chunk of either kind. A chat reply that arrives before the send call returns is no longer lost, the send button can no longer stick busy forever, and clearing the chat cancels the pending reply. The Parameters page now keeps the model's pinned revision, so two revisions of the same file no longer share settings. The updater and feedback now inherit the system proxy like the rest of Plinth, and an unparseable proxy is a visible error instead of a silent direct connection.
- **The grey window.** A dialog close always closes now: an interrupted close animation can no longer leave the modal backdrop up with the content gone, the stuck grey window clicking a "what is this?" link could leave. Escape closes any open dialog.
- **The real card, not a virtual adapter.** Hardware detection now recognises software display adapters (virtual-monitor and remote-desktop devices) by their device ids and driver names, keeps them marked as virtual instead of letting one become "this PC's card", and picks the primary GPU in one place: real before virtual, discrete before integrated, then by memory.

### Update

- **An update badge, top right.** While an update is downloading, ready or installing, a small pill in the top-right corner shows it; clicking opens a panel with the new version's notes, the release-page link and the same update buttons as the Settings card. The Settings card keeps the full details.

### Known limits

- This is the first Linux release: the Linux packages are unsigned, need glibc 2.39 (Ubuntu 24.04+, Debian 13+), the in-app updater does not cover them yet, and the Linux build was verified under WSL2 (Ubuntu 24.04, RTX 4080 SUPER) rather than on a bare-metal install. macOS is not supported yet.
- The Windows installer is not Authenticode-signed, so SmartScreen warns on first run; the update signature is separate and is in place.
- Downgrade protection lives in the setup itself, so the 0.1.0 and 0.1.1 setups still replace a newer install; 0.1.2 and 0.1.5 refuse and change nothing.
- Verification is still one Windows PC (RTX 5070 Ti 16 GB, 32 GB RAM) and a small set of model files. The interface marks estimates as estimates.

---

## 中文

### 下载与校验

- 仓库：`https://github.com/Scorp1o117/plinth`
- 发布页：`https://github.com/Scorp1o117/plinth/releases/tag/v0.1.5`
- Windows 安装包：`Plinth_0.1.5_x64-setup.exe`（Windows x64，每用户安装，不需要管理员权限）
- Linux 包：`Plinth_0.1.5_amd64.deb`（Ubuntu 24.04 及以上及其衍生版，x86_64；Debian 13 及以上）
- Linux 包：`Plinth_0.1.5_amd64.AppImage`（x86_64，不安装直接运行）
- 校验值在发布页里。安装包没有代码签名，Windows 上首次运行会弹 SmartScreen。

0.1.5 是第一个带 Linux 构建的版本。还没有 macOS 版本。可以从 0.1.2 直接装上来：设置和模型都留在原地。

### Linux（第一个版本）

- **安装包。** 桌面应用出 x86_64 Linux 的 `.deb` 和 AppImage，是在 Ubuntu 24.04 CI 上构建的。deb 还会把 `plinth` 命令行装到 `/usr/bin/plinth`；AppImage 把它带在应用旁边。
- **引擎。** 引擎目录现在带 Linux 包了：llama.cpp（锁定的 b12971 Ubuntu 版——CUDA 12.8、CUDA 13.5、CPU 和 Vulkan）、Strata 和 PolyStrata 的 CUDA 版、Basalt 的 Linux tar 包。下载按发布的 SHA-256 校验，解包方式和 Windows 一样。这个版本还不提供 Linux 的 HIP 和 SYCL 包。
- **硬件。** Linux 上从 `/sys/class/drm` 读显卡：AMD 和 Intel 卡按 PCI 编号认，AMD 显存从 sysfs 读，NVIDIA 还是走 `nvidia-smi`。认不出的卡只留一个普通 PCI 名字，不会去猜一个包配给它。
- **安装说明。** deb 里写了运行时依赖（WebKitGTK 4.1、GTK 3、libsoup 3），`apt` 会一起装。AppImage 直接跑需要 FUSE；在没有 FUSE 的系统上用 `./Plinth_0.1.5_amd64.AppImage --appimage-extract-and-run`（如果解包被拒，用 `--appimage-extract` 后跑 `squashfs-root/AppRun`）。两个包都要求 **glibc 2.39 或更新**——Ubuntu 24.04+、Debian 13+；Debian 12 及更早不支持这个构建。
- **第一个版本的限制。** Linux 构建还很新：已在 WSL2 的 Ubuntu 24.04 + RTX 4080 SUPER 上验过 release 构建、显卡识别、llama.cpp CUDA 冒烟、.deb 安装和桌面首屏，但还没在裸机安装和其他发行版上跑过。Strata/Basalt 在 Linux 上启动请按「新功能」看待。应用内更新还不覆盖 Linux 包，Linux 版要靠下载新包升级。这些包没有签名。

### 模型与库

- **从 Hugging Face 导入原生包。** 指向 Strata 或 Basalt 原生包的固定链接会作为模型导入，PLE 表和 tokenizer 附件跟在旁边。不是包的条目会被跳过、不会弄坏卡片，磁盘预算也不会跟着 junction 走。
- **父文件夹按里面的模型导入。** 选择一个装着多个模型的文件夹，会逐个导入，每个打一个勾，分片和投影仪文件跟着各自的模型走。一个模型的文件到下一模型为止：在集合根上导入不会再把子模型嵌进一个假的父模型里、也不会把字节数数两遍；单模型导入遇到装着集合的文件夹会拒绝，而不是压成一个。
- **拆分模型集合。** 库里已经有的集合也可以做同样的拆分。
- **删除模型。** 库里每个模型都有删除动作，会说清删什么、留什么、实际能腾出多少盘，并可选「同时把源文件移入回收站」（默认关、要二次确认、永远不是永久删除）。命令行有 `plinth library remove`。
- **引擎文件夹。** 加一个文件夹，Plinth 会列出这台机器上已有的 llama.cpp、Strata、PolyStrata 和 Basalt 构建，包括上游原版 Strata 包和官方 Basalt 发布包；「用这个构建」会跑和更新一样的启动测试，测过才设为当前构建。你文件夹里的东西不会被移动或改动。
- **模型家族图标。** 模型卡片、详情对话框和库列表行都带家族标记（Qwen、Llama、Gemma 等），集中在一处映射，没有命中的用中性的兜底。
- **Basalt 包那一行只认自己的包。** 「已发布的原生包」那一行现在只出现在那个包真正对应的模型的卡片上，其他能跑 Basalt 的卡片不再跟着显示。
- **Basalt 原生包跟上上游重传。** SC117 原生包在 2026-12-08 重传过（同名同大小，只改了 MTP）；Plinth 认新的 SHA-256，也仍然接受旧包，哈希不符时会打出文件真实的名称、大小和摘要，而不是一句笼统的拒绝。
- **多模态状态。** 卡片和库里会直接写这个模型是图文还是仅文本，用的是和启动时同一套事实。GGUF 视觉模型本地没有投影仪文件时，准备页会提醒，不再悄悄变成纯文本启动，并提供去取仓库自带的投影仪文件；原生包永远不提醒，因为它的引擎自己带视觉。
- **PLE 自己选、还有分片改名。** 一个模型有多个 PLE 文件时可以自己选哪一个，按模型保存。被下载器改了名（带上后缀）的分片 GGUF 也能认回自己的模型。LoRA 适配器文件会被拒绝当成模型导入，不会当权重装进来。
- **Strata 与 Basalt 的发布文件夹。** 引擎文件夹发现现在也认上游 Strata 包（按它自己的 `engine-component.json` 核对）和官方 Basalt 发布布局；找到了但不完整的构建会列出来，并说清还缺什么，不再直接藏掉。

### Studio

- **能存下来的额外启动参数。** 参数页多了一个字段，可以给引擎加额外参数——一个词一个参数，拼在 Plinth 自己传的参数之后，绝不经 shell——并随模型和启动配置一起保存。每个引擎不接受的参数会在开始构建或启动之前点名拒绝。命令行是可重复的 `plinth run --extra-arg`。
- **上下文长度可以打数字。** 滑杆上方多了一个数字框，两边绑同一个数：训练长度（32768、262144）可以直接打出来，不用靠拖；打超了和拖超了一样钳到模型上限，运行设置和保存的配置里都有。
- **准备页。** 切换引擎时不再和计划抢：页面会显示真正的加载状态、按钮真的禁用，计划出错会显示出来而不是卡住不动，切换只发一次计划请求。选离线目录的变体时保存的是真实文件名，重开后还能找得到。计划生成对未锁定的选择走快速探测，不再等读完整个 GGUF 头；网络代理输入框会给格式例子并校验协议名。
- **引擎列表不再抖。** 引擎安装中列表不会在你眼前重排，进度 tick 原地改进度条，不再重画整页（那样会让屏幕上每个动画每轮询一次就重播一遍）。
- **原生包的上下文上限。** Basalt 原生包不再停在 32768 token 的上下文，卡片和方案按包自己声明的上限走。

### 修复

- **五个反馈 bug（#83）。** 删模型删成功了不再误报失败。先输出思考块的回合里 tok/s 不再冲到天上，因为生成计时从第一块（不管是思考还是正文）开始算。回复赶在发送接口返回前到了不再被丢，发送按钮不会永远卡在忙，清掉聊天会先取消正在生成的回复。参数页现在留住模型锁定的 revision，同一文件两个版本不再共用设置。更新器和反馈现在和 Plinth 其他部分一样走系统代理，代理写错了是明明白白的报错，不再悄悄直连。
- **灰屏窗口。** 对话框关就是关了：关框动画被打断不会再只留个挡板、把内容丢下——之前点「这是什么」点出灰屏卡死的路走通了。ESC 能关掉任何打开的对话框。
- **真显卡，不再是虚拟适配器。** 硬件检测现在按设备编号和驱动名认出软件显示设备（虚拟显示器、远程桌面类），把它们标成虚拟而不是让它冒充「这台电脑的显卡」，并在一个地方选主卡：真卡优先于虚拟、独立显卡优先于集显、再比显存。

### 更新

- **右上角的更新角标。** 更新下载中、就绪或安装中时，右上角会出现一个小条；点它打开面板，里面是新版本的说明、发布页链接和设置卡片里同款的更新按钮。完整详情还在设置卡片里。

### 已知限制

- 这是第一个 Linux 版本：Linux 包没有签名、要求 glibc 2.39（Ubuntu 24.04+、Debian 13+），应用内更新还覆盖不到它们，Linux 构建是在 WSL2（Ubuntu 24.04、RTX 4080 SUPER）上验的，还没在裸机安装上跑过。还不支持 macOS。
- Windows 安装包没有 Authenticode 签名，首次运行会弹 SmartScreen；更新签名是另外一套，已经在用。
- 拒绝降级的逻辑在安装器自己身上，所以 0.1.0 和 0.1.1 的安装包仍然会覆盖更新的版本；0.1.2 和 0.1.5 会拒绝并且什么都不改。
- 验证仍然是一台 Windows 桌面（RTX 5070 Ti 16 GB、32 GB 内存）和一小批模型文件。界面里估算的地方都标了估算。
