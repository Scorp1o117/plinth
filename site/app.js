/* Plinth Official Website — Interactive Controller
 * Zero dependencies, zero external network calls, zero telemetry.
 */

const COPY_SVG =
  '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' +
  '<rect x="9" y="9" width="13" height="13" rx="2"/>' +
  '<path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>' +
  "</svg>";

const CHECK_SVG =
  '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' +
  '<polyline points="20 6 9 17 4 12"/>' +
  "</svg>";

/* Published v{{VERSION}} assets. Links and checksums live here once so buttons cannot drift apart. */
const INSTALLER = {
  url: "https://github.com/Scorp1o117/plinth/releases/download/v{{VERSION}}/Plinth_{{VERSION}}_x64-setup.exe",
  sha256: "{{WINDOWS_SHA256}}"
};

const LINUX = {
  deb: {
    url: "https://github.com/Scorp1o117/plinth/releases/download/v{{VERSION}}/Plinth_{{VERSION}}_amd64.deb"
  },
  appimage: {
    url: "https://github.com/Scorp1o117/plinth/releases/download/v{{VERSION}}/Plinth_{{VERSION}}_amd64.AppImage"
  }
};

const I18N = {
  zh: {
    pageTitle: "Plinth — 先确认能跑，再下载大模型",
    pageDesc: "Plinth 是 Windows 和 Linux 上的开源本地大模型桌面应用与命令行：下载前检查硬件适配，用图形界面或脚本运行模型，并提供固定本机 API 127.0.0.1:17870/v1",
    skip: "跳到正文",
    themeLabel: "切换深色或浅色主题",
    "nav.workflow": "怎么开始",
    "nav.benefits": "你能得到什么",
    "nav.cli": "命令行",
    "nav.interface": "界面预览",
    "nav.download": "下载",
    "nav.details": "技术细节",

    "hero.slabHeadline": "本地模型，桌面与命令行都能跑",
    "hero.ctaPrimary": "下载 v{{VERSION}}（Windows x64）",
    "hero.ctaNote": "{{WINDOWS_SIZE}} · Windows 10/11 x64 · 按用户安装，免管理员",
    "hero.linuxNote": "Linux x86_64：",
    "hero.ctaHashLabel": "Windows SHA-256",
    "hero.ctaCopyHash": "复制 SHA-256",
    "hero.ctaReleases": "查看 v{{VERSION}} 发布页",
    "hero.systemNote": "Ubuntu 24.04+ / Debian 13+（glibc 2.39）· 推荐 NVIDIA CUDA · 暂无 macOS",
    "hero.badgeReleased": "已发布 · v{{VERSION}}",
    "hero.badgeZero": "零遥测 · 默认仅本机",
    "hero.title": "先确认能跑，再下载大模型",
    "hero.lead": "Plinth 是 Windows 和 Linux 上的开源桌面应用与命令行：读取模型文件头判断硬件适配，帮你下载并启动本地推理引擎，再把固定本机 API 交给聊天软件和编程 Agent。",
    "hero.who": "适合想在个人电脑上跑开源模型，又不想手工拼命令、端口和下载校验的人。",
    "hero.apiLabel": "固定本机地址",
    "hero.systemLabel": "系统要求",
    "hero.systemLine": "Windows 10/11 x64 · Linux x86_64（Ubuntu 24.04+ / Debian 13+，glibc 2.39）· 推荐 NVIDIA CUDA · 暂无 macOS",
    "hero.ctaStar": "查看源码",
    "hero.ctaIssues": "反馈问题",

    "common.copy": "复制地址",
    "common.copyCmd": "复制命令",
    "common.copied": "已复制",
    "toast.apiCopied": "已复制固定本机地址 http://127.0.0.1:17870/v1",
    "toast.cmdCopied": "已复制命令到剪贴板",
    "toast.hashCopied": "已复制安装包完整 SHA-256",
    "toast.copyFailed": "浏览器限制自动复制，请手动选中文本复制",

    "workflow.title": "怎么开始",
    "workflow.desc": "四步：选模型、看适配、下载、启动并接入应用。",
    "workflow.s1.badge": "选模型",
    "workflow.s1.title": "挑选或导入模型",
    "workflow.s1.body": "搜索 Hugging Face 或 ModelScope，也可以导入已经在本机的模型文件夹。",
    "workflow.s2.badge": "看适配",
    "workflow.s2.title": "下载前先判断",
    "workflow.s2.body": "只读取 GGUF / safetensors 文件头，结合显存、内存和磁盘空间给出适配结果。",
    "workflow.s3.badge": "下载",
    "workflow.s3.title": "校验并断点续传",
    "workflow.s3.body": "模型下载边下边算 SHA-256，损坏文件会隔离；引擎按需下载、安装前核对完整性，重复权重硬链接去重。",
    "workflow.s4.badge": "接入",
    "workflow.s4.title": "启动后使用同一地址",
    "workflow.s4.body": "图形界面启动模型；应用和 Agent 始终连接 127.0.0.1:17870/v1。",

    "benefits.title": "你能得到什么",
    "benefits.desc": "少猜、少装、少改配置；需要你决定的地方仍然由你决定。",
    "benefits.b1.badge": "先试后下",
    "benefits.b1.title": "少下载错的模型",
    "benefits.b1.body": "在下载几十 GB 之前知道这台电脑大概能跑、会慢还是放不下，并看到更合适的量化建议。",
    "benefits.b2.badge": "桌面 GUI",
    "benefits.b2.title": "不用手拼启动命令",
    "benefits.b2.body": "模型、量化、上下文、显卡层数和 KV 缓存都能在界面里调整，也可以保存多套配置。",
    "benefits.b3.badge": "引擎选择",
    "benefits.b3.title": "推荐引擎，也允许换",
    "benefits.b3.body": "Plinth 按显卡和模型推荐 llama.cpp、Strata、PolyStrata 或 Basalt；你可以覆盖推荐并查看引擎真实报错。",
    "benefits.b4.badge": "下载管理",
    "benefits.b4.title": "续传、校验和去重",
    "benefits.b4.body": "模型下载可续传并计算 SHA-256；下载的引擎安装前也会核对完整性。损坏文件会被隔离，相同权重只占一份磁盘。",
    "benefits.b5.badge": "API 与监控",
    "benefits.b5.title": "一个地址，状态可见",
    "benefits.b5.body": "OpenAI 兼容和 Anthropic Messages 使用同一本机端口；界面显示速度、显存、上下文占用。",
    "benefits.b6.badge": "CLI / Agent",
    "benefits.b6.title": "脚本和 Agent 也能用",
    "benefits.b6.body": "plinth CLI 随应用安装；脚本可以检查硬件和模型适配、下载、启动或停止模型，并读取稳定的 JSON 输出。",

    "cli.title": "桌面应用之外，还有 plinth 命令行",
    "cli.desc": "plinth / plinth.exe 随应用一起安装，面向 shell 脚本、Claude Code、Codex、Kiro 和自动化；它与桌面应用共用同一个模型库、设置和网关端口。",
    "cli.tabs.probe": "探测与适配",
    "cli.tabs.download": "预检与下载",
    "cli.tabs.run": "运行与停止",
    "cli.docLink": "完整 CLI 契约",
    "cli.skillLink": "Agent 技能",
    "cli.f1.title": "随应用安装",
    "cli.f1.body": "Windows 的 plinth.exe 在应用安装目录中（默认 %LOCALAPPDATA%\\Plinth），设置里可加入当前用户 PATH；Linux deb 装到 /usr/bin/plinth。AppImage 包内带 usr/bin/plinth，但自身不提供持久 PATH 项。",
    "cli.f2.title": "机器可读契约",
    "cli.f2.body": "--json 是全局参数：stdout 是稳定 JSON；长时间运行的命令按行输出 NDJSON。失败写结构化 stderr，并使用稳定退出码 0/1/2/3/4/5/6/64。",
    "cli.f3.title": "脚本友好",
    "cli.f3.body": "除 plinth library remove 会在终端里确认一次外，其余命令不读 stdin；无终端时它会拒绝而不是等待。大文件写入和破坏性操作有 --dry-run、--yes 或 --confirm 等显式防线。",
    "cli.f4.title": "同一个 Plinth",
    "cli.f4.body": "CLI 与桌面应用读写同一个模型库和 settings.json，并默认使用应用保存的网关端口（未改时为 17870）。应用打开时，plinth status 能看到它的网关，stop --model-only 只卸载模型，不会关闭应用。",

    "gallery.title": "界面预览",
    "gallery.desc": "真实桌面截图：运行、监控、调参和测速。",
    "gallery.tabs.studio": "工作台",
    "gallery.tabs.monitor": "实时监控",
    "gallery.tabs.tuning": "显存与参数",
    "gallery.tabs.bench": "内建测速",
    "gallery.liveBadge": "真实应用截图",

    "download.title": "下载与系统要求",
    "download.desc": "当前发布版本是 v{{VERSION}}。下载后请先核对 SHA-256。",
    "download.win.title": "Windows 10/11 x64",
    "download.win.body": "{{WINDOWS_SIZE}} 安装包，按当前用户安装，不需要管理员权限。安装包未做 Authenticode 签名，首次运行可能触发 SmartScreen。",
    "download.win.cta": "下载 Windows 安装包",
    "download.win.hash": "SHA-256：{{SHORT_SHA256}}（复制按钮取完整值）",
    "download.linux.title": "Linux x86_64",
    "download.linux.body": "Ubuntu 24.04+ 或 Debian 13+（glibc 2.39）。deb 会安装运行时依赖；AppImage 免安装，直接运行需要 FUSE。",
    "download.linux.deb": ".deb · {{DEB_SIZE}}",
    "download.linux.appimage": "AppImage · {{APPIMAGE_SIZE}}",
    "download.hardwareNote": "推荐 NVIDIA CUDA 显卡。AMD、Intel 或纯 CPU 机器可以经 llama.cpp 或相应引擎包尝试；实际速度取决于模型、显卡、内存和磁盘。",

    "details.title": "技术细节与限制",
    "details.desc": "安装安全、兼容范围和已知限制集中在这里；完整事实以发布说明和文档为准。",
    "details.signing.title": "签名与安装安全",
    "details.signing.kicker": "Windows / Linux",
    "details.signing.p1": "Windows 安装包和 Linux 包都没有代码签名。Windows 首次运行可能出现 SmartScreen；核对发布页 SHA-256 后，选择「更多信息 → 仍要运行」。",
    "details.signing.p2": "Windows 的应用更新另有更新包签名。Linux 应用内更新会核对 AppImage 的 SHA-256 和大小；deb 只下载新包并显示安装命令，Plinth 不会替你运行 sudo。更新链路的完整事实见更新通道文档。",
    "details.linux.title": "Linux 验证范围与 AppImage",
    "details.linux.kicker": "Ubuntu / Debian",
    "details.linux.p1": "Linux 已在 WSL2 的 Ubuntu 24.04 + RTX 4080 SUPER 上验证：release 构建、硬件识别、llama.cpp CUDA 冒烟、deb 安装和 AppImage 解包首屏。其他发行版与裸机 Linux 尚未验证。",
    "details.linux.p2": "系统没有 FUSE 时，用 `./Plinth_{{VERSION}}_amd64.AppImage --appimage-extract-and-run`；仍失败则先 `--appimage-extract`，再运行 `squashfs-root/AppRun`。",
    "details.engines.title": "引擎与模型验证范围",
    "details.engines.kicker": "llama.cpp / Strata / PolyStrata / Basalt",
    "details.engines.p1": "引擎不随安装包分发，会在需要时下载。Plinth 用内置固定值或 GitHub 官方接口核对完整性；没有可信来源能担保的文件不会被安装。三套专用引擎只在一张 RTX 5070 Ti 16 GB 上真实运行过 Qwen4-35B-A3B；AMD、Intel 和 CUDA 12 包只经过下载、校验和解压，没有在对应显卡上实测。",
    "details.engines.p2": "其他模型和硬件可以尝试，但属于尽力支持：启动前会提示验证范围，失败时展示引擎自己的报错。Basalt 首次转换约需 37 GB 额外磁盘，Strata 一次转换约 25 GB、约 60 分钟，都需要你确认后才开始。",
    "details.sources.title": "模型来源、镜像与网络",
    "details.sources.kicker": "Hugging Face / ModelScope / GitHub",
    "details.sources.p1": "Hugging Face 是默认模型来源，ModelScope 可作为完整替代来源；只有当路径、大小和 SHA-256 与权威来源一致时，镜像文件才会被使用。镜像可以传送字节，不能改变校验规则。",
    "details.sources.p2": "网络检查会逐项显示各来源是否可达并建议顺序，但只有在你点击确认后才会修改设置。镜像无法证明引擎文件完整性时，下载或更新仍回落到 GitHub 官方接口。",
    "details.privacy.title": "隐私、远程访问与密钥",
    "details.privacy.kicker": "默认仅本机",
    "details.privacy.p1": "Plinth 没有遥测、账号或崩溃上报；反馈前会预览并脱敏。默认只监听 127.0.0.1。",
    "details.privacy.p2": "可选局域网共享使用明文 HTTP，仅限私有网络地址，可要求访问密钥。跨不可信网络请使用 VPN 或其他加密链路；令牌和密钥保存在操作系统凭据库或 Linux 用户专用文件中。",
    "details.limits.title": "其他已知限制",
    "details.limits.kicker": "v{{VERSION}}",
    "details.limits.p1": "显存和速度都是估算，不是性能承诺；下载暂不支持限速。",
    "details.limits.p2": "PolyStrata 的 nvfp4 缓存只做了代码测试，未在真机验证；双卡 Strata 的上下文计算仍可能超出模型训练窗口。",
    "details.links.release": "{{VERSION}} 发布说明",
    "details.links.linux": "README：Linux",
    "details.links.updates": "更新通道",
    "details.links.linuxUpdates": "Linux 更新细节",
    "details.links.security": "安全说明",
    "details.links.cli": "Agent CLI 文档",

    "cta.badge": "v{{VERSION}} 已发布",
    "cta.title": "下载 Plinth，或先看看源码",
    "cta.desc": "遇到问题请在 GitHub Issues 里带上系统、显卡、模型和引擎信息。",
    "cta.releases": "前往 Releases",
    "cta.star": "GitHub 源码",
    "cta.issues": "提交问题",

    "footer.meta": "Apache-2.0 开源协议 · Resource Han Rounded（SIL OFL 1.1）· 纯静态零遥测",
    "footer.issues": "问题反馈",
    "footer.notes": "{{VERSION}} 发布说明"
  },
  en: {
    pageTitle: "Plinth — Check fit before you download a model",
    pageDesc: "Plinth is an open-source local model desktop app and CLI for Windows and Linux. Check hardware fit before downloading, run models from the GUI or scripts, and serve one fixed local API at 127.0.0.1:17870/v1.",
    skip: "Skip to content",
    themeLabel: "Toggle light or dark theme",
    "nav.workflow": "How it works",
    "nav.benefits": "What you get",
    "nav.cli": "CLI",
    "nav.interface": "Screenshots",
    "nav.download": "Download",
    "nav.details": "Technical details",

    "hero.slabHeadline": "Run local models from the GUI or CLI",
    "hero.ctaPrimary": "Download v{{VERSION}} (Windows x64)",
    "hero.ctaNote": "{{WINDOWS_SIZE}} · Windows 10/11 x64 · per-user install, no admin",
    "hero.linuxNote": "Linux x86_64:",
    "hero.ctaHashLabel": "Windows SHA-256",
    "hero.ctaCopyHash": "Copy SHA-256",
    "hero.ctaReleases": "View the v{{VERSION}} release",
    "hero.systemNote": "Ubuntu 24.04+ / Debian 13+ (glibc 2.39) · NVIDIA CUDA recommended · no macOS build",
    "hero.badgeReleased": "Released · v{{VERSION}}",
    "hero.badgeZero": "Zero telemetry · local by default",
    "hero.title": "Know whether a model fits before you download it",
    "hero.lead": "Plinth is an open-source desktop app and command line for Windows and Linux. It reads model headers to estimate hardware fit, downloads and starts a local inference engine, and gives chat apps and coding agents one fixed local API.",
    "hero.who": "For people who want to run open models on their own PC without setting up commands, ports, and verification steps by hand.",
    "hero.apiLabel": "Fixed local endpoint",
    "hero.systemLabel": "System requirements",
    "hero.systemLine": "Windows 10/11 x64 · Linux x86_64 (Ubuntu 24.04+ / Debian 13+, glibc 2.39) · NVIDIA CUDA recommended · no macOS build",
    "hero.ctaStar": "View source",
    "hero.ctaIssues": "Report an issue",

    "common.copy": "Copy URL",
    "common.copyCmd": "Copy command",
    "common.copied": "Copied",
    "toast.apiCopied": "Copied http://127.0.0.1:17870/v1",
    "toast.cmdCopied": "Command copied to clipboard",
    "toast.hashCopied": "Full installer SHA-256 copied",
    "toast.copyFailed": "Clipboard blocked by the browser. Copy the text manually.",

    "workflow.title": "Start in four steps",
    "workflow.desc": "Pick a model, check fit, download it, start it, and connect your apps.",
    "workflow.s1.badge": "Pick",
    "workflow.s1.title": "Choose or import a model",
    "workflow.s1.body": "Search Hugging Face or ModelScope, or import a model folder already on this PC.",
    "workflow.s2.badge": "Check",
    "workflow.s2.title": "Judge fit before downloading",
    "workflow.s2.body": "Reads only GGUF / safetensors headers, then compares the model with your VRAM, RAM, and free disk space.",
    "workflow.s3.badge": "Download",
    "workflow.s3.title": "Verified and resumable",
    "workflow.s3.body": "Model downloads are SHA-256 hashed as they arrive, and bad files are quarantined. Engines download on demand and are integrity-checked before installation; duplicate weights are deduplicated with hard links.",
    "workflow.s4.badge": "Connect",
    "workflow.s4.title": "Start once, use one address",
    "workflow.s4.body": "Start the model from the GUI; apps and agents keep using 127.0.0.1:17870/v1.",

    "benefits.title": "What Plinth does for you",
    "benefits.desc": "Less guessing, less setup, and less reconfiguration — with the important choices still yours.",
    "benefits.b1.badge": "Fit first",
    "benefits.b1.title": "Avoid the wrong download",
    "benefits.b1.body": "Know whether a model is likely to run, run slowly, or not fit before downloading tens of gigabytes, with a suitable quant suggested when one is available.",
    "benefits.b2.badge": "Desktop GUI",
    "benefits.b2.title": "No hand-built launch commands",
    "benefits.b2.body": "Adjust the model, quant, context, GPU layers, and KV cache in the interface, then save multiple profiles.",
    "benefits.b3.badge": "Engine choice",
    "benefits.b3.title": "Recommended, not forced",
    "benefits.b3.body": "Plinth recommends llama.cpp, Strata, PolyStrata, or Basalt for your GPU and model. You can override it and see the engine's real error if a start fails.",
    "benefits.b4.badge": "Downloads",
    "benefits.b4.title": "Resume, verify, deduplicate",
    "benefits.b4.body": "Model downloads are resumable and SHA-256 hashed. Downloaded engines are integrity-checked before installation. Damaged files are quarantined, and identical weights cost disk space only once.",
    "benefits.b5.badge": "API & monitoring",
    "benefits.b5.title": "One address, visible state",
    "benefits.b5.body": "OpenAI-compatible and Anthropic Messages endpoints share the same local port. The GUI shows speed, VRAM, and context use.",
    "benefits.b6.badge": "CLI / Agent",
    "benefits.b6.title": "Scripts and agents included",
    "benefits.b6.body": "The plinth CLI ships with the app; scripts can check hardware and model fit, download, start, or stop models, and read stable JSON output.",

    "cli.title": "Beyond the desktop app: the plinth CLI",
    "cli.desc": "plinth / plinth.exe ships with the app for shell scripts, Claude Code, Codex, Kiro, and automation. It shares the desktop app's model library, settings, and gateway port.",
    "cli.tabs.probe": "Probe & fit",
    "cli.tabs.download": "Dry-run & download",
    "cli.tabs.run": "Run & stop",
    "cli.docLink": "Full CLI contract",
    "cli.skillLink": "Agent skill",
    "cli.f1.title": "Installed with the app",
    "cli.f1.body": "On Windows, plinth.exe sits beside the app in the install folder (default %LOCALAPPDATA%\\Plinth), and Settings can add it to the user PATH. The Linux deb installs /usr/bin/plinth; an AppImage carries usr/bin/plinth inside the package but does not provide a persistent PATH entry by itself.",
    "cli.f2.title": "Machine-readable contract",
    "cli.f2.body": "--json is global. stdout is stable JSON, or NDJSON one object per line for long-running commands; failures use structured stderr and stable exit codes 0/1/2/3/4/5/6/64.",
    "cli.f3.title": "Script-friendly",
    "cli.f3.body": "No command reads stdin except the single confirmation in plinth library remove; without a terminal it refuses instead of waiting. Large writes and destructive actions have explicit guardrails such as --dry-run, --yes, or --confirm.",
    "cli.f4.title": "The same Plinth",
    "cli.f4.body": "The CLI and desktop app read and write the same model library and settings.json, and commands use the app's saved gateway port (17870 unless changed). While the app is open, plinth status sees its gateway and stop --model-only unloads the model without closing the app.",

    "gallery.title": "Screenshots",
    "gallery.desc": "Real desktop captures covering running, monitoring, tuning, and benchmarking.",
    "gallery.tabs.studio": "Studio",
    "gallery.tabs.monitor": "Live monitor",
    "gallery.tabs.tuning": "VRAM & tuning",
    "gallery.tabs.bench": "Benchmark",
    "gallery.liveBadge": "Real app captures",

    "download.title": "Download and requirements",
    "download.desc": "The current release is v{{VERSION}}. Verify the SHA-256 after downloading.",
    "download.win.title": "Windows 10/11 x64",
    "download.win.body": "The {{WINDOWS_SIZE}} installer uses a per-user install with no administrator prompt. It has no Authenticode signature, so SmartScreen may warn on first run.",
    "download.win.cta": "Download for Windows",
    "download.win.hash": "SHA-256: {{SHORT_SHA256}} (the copy button uses the full value)",
    "download.linux.title": "Linux x86_64",
    "download.linux.body": "Ubuntu 24.04+ or Debian 13+ (glibc 2.39). The deb installs runtime dependencies; the AppImage runs without installing and needs FUSE for direct use.",
    "download.linux.deb": ".deb · {{DEB_SIZE}}",
    "download.linux.appimage": "AppImage · {{APPIMAGE_SIZE}}",
    "download.hardwareNote": "An NVIDIA CUDA GPU is recommended. AMD, Intel, and CPU-only machines can try llama.cpp or the matching engine packages; real speed depends on the model, GPU, RAM, and disk.",

    "details.title": "Technical details and limits",
    "details.desc": "Install safety, compatibility scope, and known limits live here; the release notes and docs carry the complete facts.",
    "details.signing.title": "Signatures and install safety",
    "details.signing.kicker": "Windows / Linux",
    "details.signing.p1": "Neither the Windows installer nor the Linux packages are code-signed. Windows may show SmartScreen on first run; verify the SHA-256 on the release page, then choose More info → Run anyway.",
    "details.signing.p2": "Windows app updates use a separate update-package signature. Linux in-app updates verify the AppImage SHA-256 and size; for a deb, Plinth only downloads the package and shows the install command — it never runs sudo for you. See the update-channel doc for the complete update-chain facts.",
    "details.linux.title": "Linux verification scope and AppImage",
    "details.linux.kicker": "Ubuntu / Debian",
    "details.linux.p1": "Linux was verified on Ubuntu 24.04 in WSL2 with an RTX 4080 SUPER: release build, hardware detection, llama.cpp CUDA smoke test, deb install, and AppImage first screen after extraction. Other distributions and bare-metal Linux are not yet verified.",
    "details.linux.p2": "Without FUSE, run `./Plinth_{{VERSION}}_amd64.AppImage --appimage-extract-and-run`; if that still fails, run `--appimage-extract` first and then `squashfs-root/AppRun`.",
    "details.engines.title": "Engine and model verification scope",
    "details.engines.kicker": "llama.cpp / Strata / PolyStrata / Basalt",
    "details.engines.p1": "Engines are not bundled; they download on demand. Plinth checks integrity against compiled pins or the official GitHub API and refuses files no trusted source can vouch for. The three specialist engines have only actually been run with Qwen4-35B-A3B on one RTX 5070 Ti 16 GB PC. The AMD, Intel, and CUDA 12 packages were downloaded, checked, and unpacked, but not run on matching hardware.",
    "details.engines.p2": "Other models and hardware are best-effort: Plinth warns before launch and surfaces the engine's own error on failure. Basalt's first conversion needs about 37 GB of extra disk; a Strata conversion is about 25 GB and 60 minutes. Both wait for explicit confirmation.",
    "details.sources.title": "Model sources, mirrors, and network",
    "details.sources.kicker": "Hugging Face / ModelScope / GitHub",
    "details.sources.p1": "Hugging Face is the default model source, with ModelScope available as a full alternative. A mirrored model file is used only when its path, size, and SHA-256 match the authority. A mirror can carry bytes; it cannot change the verification rules.",
    "details.sources.p2": "The network check shows whether each source answers and suggests an order, but nothing changes unless you click. When a mirror cannot prove an engine file's integrity, the download or update falls back to the official GitHub API.",
    "details.privacy.title": "Privacy, remote access, and keys",
    "details.privacy.kicker": "Loopback by default",
    "details.privacy.p1": "Plinth has no telemetry, accounts, or crash uploads. Feedback is previewed and redacted first. The gateway listens only on 127.0.0.1 by default.",
    "details.privacy.p2": "Optional LAN sharing uses plain HTTP, accepts only private network addresses, and can require an access key. Use a VPN or another encrypted path across untrusted networks. Tokens and keys live in the operating-system credential store or a user-only file on Linux.",
    "details.limits.title": "Other known limits",
    "details.limits.kicker": "v{{VERSION}}",
    "details.limits.p1": "VRAM and speed figures are estimates, not performance promises; downloads have no rate-limit control yet.",
    "details.limits.p2": "PolyStrata's nvfp4 cache was code-tested but not run on real hardware; a two-card Strata start can still size context beyond the model's trained window.",
    "details.links.release": "{{VERSION}} release notes",
    "details.links.linux": "README: Linux",
    "details.links.updates": "Update channel",
    "details.links.linuxUpdates": "Linux update details",
    "details.links.security": "Security notes",
    "details.links.cli": "Agent CLI docs",

    "cta.badge": "v{{VERSION}} released",
    "cta.title": "Download Plinth, or inspect the source first",
    "cta.desc": "When reporting a problem, include your OS, GPU, model, and engine in the GitHub issue.",
    "cta.releases": "Go to Releases",
    "cta.star": "GitHub source",
    "cta.issues": "Open an issue",

    "footer.meta": "Apache-2.0 License · Resource Han Rounded (SIL OFL 1.1) · Pure static, zero telemetry",
    "footer.issues": "Issues",
    "footer.notes": "{{VERSION}} release notes"
  }
};

const GALLERY_DATA = {
  studio: {
    images: {
      zh: { light: "./assets/screenshots/workspace-zh-light.png", dark: "./assets/screenshots/workspace-zh-dark.png" },
      en: { light: "./assets/screenshots/workspace-en-light.png", dark: "./assets/screenshots/workspace-zh-dark.png" }
    },
    meta: "RTX 5070 Ti · llama.cpp · :17870",
    zh: {
      title: "工作台 · 运行状态和接口地址",
      desc: "查看当前模型、速度、显存和固定本机 API。",
      alt: "Plinth 桌面端工作台界面，显示运行状态、速度和固定本机接口"
    },
    en: {
      title: "Studio · status and endpoint in one view",
      desc: "See the active model, speed, VRAM, and fixed local API.",
      alt: "Plinth Studio showing running state, speed, VRAM, and the fixed local endpoint"
    }
  },
  monitor: {
    images: {
      zh: { light: "./assets/screenshots/monitor-zh-light.png", dark: "./assets/screenshots/monitor-zh-dark.png" },
      en: { light: "./assets/screenshots/monitor-en-light.png", dark: "./assets/screenshots/monitor-zh-dark.png" }
    },
    meta: "NVML · tok/s · Context",
    zh: {
      title: "实时监控 · 速度和硬件占用",
      desc: "查看生成速度、首字延迟、上下文、显存和 GPU 利用率。",
      alt: "Plinth 实时监控界面，显示速度、上下文和显卡占用"
    },
    en: {
      title: "Live monitor · throughput and hardware use",
      desc: "Track generation speed, first-token latency, context, VRAM, and GPU utilization.",
      alt: "Plinth live monitor showing speed, context use, and GPU metrics"
    }
  },
  tuning: {
    images: {
      zh: { light: "./assets/screenshots/tuning-light.png", dark: "./assets/screenshots/tuning-dark.png" },
      en: { light: "./assets/screenshots/tuning-light.png", dark: "./assets/screenshots/tuning-dark.png" }
    },
    meta: "Profiles · KV cache · Launch preview",
    zh: {
      title: "显存与参数 · 配置可保存",
      desc: "调整上下文、层数和缓存，同时预览实际启动命令。",
      alt: "Plinth 显存预估与参数界面"
    },
    en: {
      title: "VRAM & tuning · saved profiles",
      desc: "Adjust context, layers, and cache while previewing the real launch command.",
      alt: "Plinth VRAM estimate and tuning view"
    }
  },
  bench: {
    images: {
      zh: { light: "./assets/screenshots/bench-light.png", dark: "./assets/screenshots/bench-dark.png" },
      en: { light: "./assets/screenshots/bench-light.png", dark: "./assets/screenshots/bench-dark.png" }
    },
    meta: "Prefill · Decode · TTFT",
    zh: {
      title: "内建测速 · 对比引擎和配置",
      desc: "在本机测量预填充、解码和首字延迟。",
      alt: "Plinth 内建测速界面"
    },
    en: {
      title: "Benchmark · compare engines and profiles",
      desc: "Measure prefill, decode, and first-token latency on this PC.",
      alt: "Plinth built-in benchmark view"
    }
  }
};

const CLI_DATA = {
  probe: {
    exitCode: "fit exit 0 / 2",
    cmd: "plinth hw --json\nplinth hub probe Qwen/Qwen3-0.6B-GGUF --quick --json\nplinth models fit <model> --json",
    zh: {
      cmdTitle: "PowerShell / shell · 探测硬件与适配",
      cmdNote: "先探测硬件，再只读模型文件头判断适配；models fit 的退出码可直接进脚本分支。",
      outTitle: "机器可读字段（节选）",
      outNote: "hub probe 是 schema 2；其他结果对象通常是 schema 1。",
      out: "hw → os / cpu / memory / gpus[] / volumes[]\nhub probe → schema 2 · recommended_variant\nmodels fit → fits / engine / engine_order\nexit → 0 适配 · 2 不适配"
    },
    en: {
      cmdTitle: "PowerShell / shell · Probe hardware and fit",
      cmdNote: "Probe hardware first, then read only model headers to judge fit; the models fit exit code can drive script branches.",
      outTitle: "Machine-readable fields (excerpt)",
      outNote: "hub probe is schema 2; other result objects are normally schema 1.",
      out: "hw → os / cpu / memory / gpus[] / volumes[]\nhub probe → schema 2 · recommended_variant\nmodels fit → fits / engine / engine_order\nexit → 0 fits · 2 does not fit"
    }
  },
  download: {
    exitCode: "guards · 0 / 2",
    cmd: "plinth download Qwen/Qwen3-0.6B-GGUF Qwen3-0.6B-Q8_0.gguf --dry-run --json\nplinth download Qwen/Qwen3-0.6B-GGUF Qwen3-0.6B-Q8_0.gguf --json",
    zh: {
      cmdTitle: "PowerShell / shell · dry-run 后再下载",
      cmdNote: "dry-run 会查询大小与哈希并检查磁盘和预算，不写任何文件；通过后再去掉它下载。",
      outTitle: "机器可读字段（节选）",
      outNote: "guards.ok false 或磁盘 / 预算守卫拒绝时退出 2。",
      out: "dry-run → repo / file / bytes / sha256\nguards → disk / budget / ok\nexit → 0 允许 · 2 拒绝\nnote → --dry-run 不写磁盘"
    },
    en: {
      cmdTitle: "PowerShell / shell · Dry-run before downloading",
      cmdNote: "dry-run fetches size and hash, checks disk and budget, and writes nothing; remove it only after the guards pass.",
      outTitle: "Machine-readable fields (excerpt)",
      outNote: "Exit 2 when guards.ok is false or a disk / budget guard refuses.",
      out: "dry-run → repo / file / bytes / sha256\nguards → disk / budget / ok\nexit → 0 allowed · 2 refused\nnote → --dry-run writes nothing"
    }
  },
  run: {
    exitCode: "NDJSON stream",
    cmd: "plinth run <model.gguf> --json\nplinth status --json\nplinth stop --model-only --json",
    zh: {
      cmdTitle: "PowerShell / shell · 启动、查看与卸载模型",
      cmdNote: "run 要保持进程运行；ready 一行出现后，应用和 Agent 使用同一个本地地址。stop --model-only 只卸载模型，不关闭桌面应用。",
      outTitle: "机器可读字段（节选）",
      outNote: "run、serve、gateway、quickstart 和 metrics live 按行输出 JSON；进度与错误在 stderr。",
      out: "run ready → api_base / messages_url / model / port\nstatus → running / url / pid / model{...}\nstop → stopped / mode=model_only\nstatus exit → 0 有网关 · 3 无网关"
    },
    en: {
      cmdTitle: "PowerShell / shell · Run, inspect, and unload",
      cmdNote: "Keep run alive; once the ready line appears, apps and agents use the same local address. stop --model-only unloads the model without closing the desktop app.",
      outTitle: "Machine-readable fields (excerpt)",
      outNote: "run, serve, gateway, quickstart, and metrics live print one JSON object per line; progress and errors go to stderr.",
      out: "run ready → api_base / messages_url / model / port\nstatus → running / url / pid / model{...}\nstop → stopped / mode=model_only\nstatus exit → 0 gateway up · 3 no gateway"
    }
  }
};

const state = {
  lang: document.documentElement.getAttribute("data-lang") === "en" ? "en" : "zh",
  theme: document.documentElement.getAttribute("data-theme") === "dark" ? "dark" : "light",
  gallery: "studio",
  cli: "probe"
};

let toastTimer = null;

function motionMs(name) {
  const raw = getComputedStyle(document.documentElement).getPropertyValue(name);
  const v = parseFloat(raw);
  return Number.isFinite(v) ? v : 0;
}

function motionEase(name) {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim();
}

const reducedMotion = () => !!(window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches);

function panelIn(el) {
  if (!el || !el.animate || reducedMotion()) return;
  el._motion?.cancel();
  el._motion = el.animate(
    [
      { opacity: 0.4, transform: `translateY(${parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--shift-sm")) || 0}px)` },
      { opacity: 1, transform: "none" }
    ],
    { duration: motionMs("--motion-short"), easing: motionEase("--ease-enter") }
  );
}

function t(key) {
  return (I18N[state.lang] && I18N[state.lang][key]) || I18N.zh[key] || key;
}

function showToast(message) {
  const toast = document.getElementById("toast");
  const msg = document.getElementById("toast-msg");
  if (!toast || !msg) return;
  msg.textContent = message;
  toast.classList.remove("is-leaving");
  toast.classList.add("is-visible");
  window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => {
    toast.classList.remove("is-visible");
    toast.classList.add("is-leaving");
    window.setTimeout(() => toast.classList.remove("is-leaving"), motionMs("--motion-fast"));
  }, 2400);
}

async function copyText(text, buttonEl, labelKey, toastKey) {
  let ok = false;
  try {
    if (navigator.clipboard && navigator.clipboard.writeText) {
      await navigator.clipboard.writeText(text);
      ok = true;
    }
  } catch {
    ok = false;
  }

  if (!ok) {
    try {
      const area = document.createElement("textarea");
      area.value = text;
      area.setAttribute("readonly", "");
      area.style.position = "fixed";
      area.style.opacity = "0";
      document.body.appendChild(area);
      area.select();
      ok = document.execCommand("copy");
      document.body.removeChild(area);
    } catch {
      ok = false;
    }
  }

  if (ok) {
    showToast(t(toastKey));
    if (buttonEl) {
      buttonEl.classList.add("is-copied");
      buttonEl.innerHTML = CHECK_SVG + "<span>" + t("common.copied") + "</span>";
      window.clearTimeout(buttonEl._resetTimer);
      buttonEl._resetTimer = window.setTimeout(() => {
        buttonEl.classList.remove("is-copied");
        buttonEl.innerHTML = COPY_SVG + "<span>" + t(labelKey) + "</span>";
      }, 1800);
    }
  } else {
    showToast(t("toast.copyFailed"));
  }
}

function applyTranslations() {
  document.documentElement.setAttribute("lang", state.lang === "en" ? "en" : "zh-CN");
  document.documentElement.setAttribute("data-lang", state.lang);
  document.title = t("pageTitle");

  const metaDesc = document.querySelector('meta[name="description"]');
  if (metaDesc) metaDesc.setAttribute("content", t("pageDesc"));

  const themeBtn = document.getElementById("theme-toggle");
  if (themeBtn) {
    themeBtn.setAttribute("aria-label", t("themeLabel"));
    themeBtn.setAttribute("title", t("themeLabel"));
  }

  document.querySelectorAll(".sha-copy-btn").forEach((btn) => {
    btn.setAttribute("title", t("hero.ctaCopyHash"));
  });

  document.querySelectorAll("[data-i18n]").forEach((el) => {
    const key = el.getAttribute("data-i18n");
    if (!key) return;
    const value = t(key);
    if (!value.includes("`")) {
      el.textContent = value;
      return;
    }
    const parts = value.split(/`([^`]+)`/g);
    el.replaceChildren(...parts.map((part, index) => {
      if (index % 2 === 0) return document.createTextNode(part);
      const code = document.createElement("code");
      code.textContent = part;
      return code;
    }));
  });

  document.querySelectorAll("[data-set-lang]").forEach((btn) => {
    const isActive = btn.getAttribute("data-set-lang") === state.lang;
    btn.setAttribute("aria-pressed", String(isActive));
  });

  renderGallery(false);
  renderCli(false);
}

function setTheme(nextTheme) {
  state.theme = nextTheme === "dark" ? "dark" : "light";
  document.documentElement.setAttribute("data-theme", state.theme);
  const metaTheme = document.querySelector('meta[name="theme-color"]');
  if (metaTheme) metaTheme.setAttribute("content", state.theme === "dark" ? "#111213" : "#EEEFEF");
  try {
    localStorage.setItem("plinth-theme", state.theme);
  } catch {}
  renderGallery(true);
}

function setLang(nextLang) {
  state.lang = nextLang === "en" ? "en" : "zh";
  try {
    localStorage.setItem("plinth-lang", state.lang);
  } catch {}
  applyTranslations();
}

function renderGallery(animate) {
  const item = GALLERY_DATA[state.gallery] || GALLERY_DATA.studio;
  const img = document.getElementById("gallery-img");
  const title = document.getElementById("gallery-caption-title");
  const desc = document.getElementById("gallery-caption-desc");
  const meta = document.getElementById("gallery-meta");
  const panel = document.getElementById("gallery-panel");

  document.querySelectorAll("[data-gallery]").forEach((btn) => {
    const selected = btn.getAttribute("data-gallery") === state.gallery;
    btn.setAttribute("aria-selected", String(selected));
    btn.setAttribute("tabindex", selected ? "0" : "-1");
    if (selected && panel) panel.setAttribute("aria-labelledby", btn.id);
  });

  const copy = item[state.lang] || item.zh;
  const nextSrc = (item.images[state.lang] && item.images[state.lang][state.theme]) || item.images.zh.light;

  if (title) title.textContent = copy.title;
  if (desc) desc.textContent = copy.desc;
  if (meta) meta.textContent = item.meta;

  if (img) {
    img.alt = copy.alt;
    if (img.getAttribute("src") !== nextSrc) {
      if (animate) {
        const pre = new Image();
        pre.onload = () => {
          img.setAttribute("src", nextSrc);
          img.classList.remove("is-swapping");
        };
        pre.onerror = () => {
          img.setAttribute("src", nextSrc);
          img.classList.remove("is-swapping");
        };
        img.classList.add("is-swapping");
        pre.src = nextSrc;
      } else {
        img.setAttribute("src", nextSrc);
      }
    }
  }
  if (animate) panelIn(panel);
}

function renderCli(animate) {
  const item = CLI_DATA[state.cli] || CLI_DATA.probe;
  const copy = item[state.lang] || item.zh;
  const panel = document.getElementById("cli-panel");

  document.querySelectorAll("[data-cli]").forEach((btn) => {
    const selected = btn.getAttribute("data-cli") === state.cli;
    btn.setAttribute("aria-selected", String(selected));
    btn.setAttribute("tabindex", selected ? "0" : "-1");
    if (selected && panel) panel.setAttribute("aria-labelledby", btn.id);
  });

  const cmdTitle = document.getElementById("cli-cmd-title");
  const cmdCode = document.getElementById("cli-cmd-code");
  const cmdNote = document.getElementById("cli-cmd-note");
  const outTitle = document.getElementById("cli-out-title");
  const outCode = document.getElementById("cli-out-code");
  const outNote = document.getElementById("cli-out-note");
  const exitBadge = document.getElementById("cli-exit-badge");

  if (cmdTitle) cmdTitle.textContent = copy.cmdTitle;
  if (cmdCode) cmdCode.textContent = item.cmd;
  if (cmdNote) cmdNote.textContent = copy.cmdNote;
  if (outTitle) outTitle.textContent = copy.outTitle;
  if (outCode) outCode.textContent = copy.out;
  if (outNote) outNote.textContent = copy.outNote;
  if (exitBadge) exitBadge.textContent = item.exitCode;
  if (animate) panelIn(panel);
}

function wireTabKeyboard(containerId, selector, onSelect) {
  const container = document.getElementById(containerId);
  if (!container) return;
  container.addEventListener("keydown", (event) => {
    const tabs = Array.from(container.querySelectorAll(selector));
    const idx = tabs.indexOf(document.activeElement);
    if (idx === -1) return;

    let nextIdx = -1;
    if (event.key === "ArrowRight") nextIdx = (idx + 1) % tabs.length;
    else if (event.key === "ArrowLeft") nextIdx = (idx - 1 + tabs.length) % tabs.length;
    else if (event.key === "Home") nextIdx = 0;
    else if (event.key === "End") nextIdx = tabs.length - 1;

    if (nextIdx !== -1) {
      event.preventDefault();
      const target = tabs[nextIdx];
      target.focus();
      onSelect(target);
    }
  });
}

function initScrollReveal() {
  const targets = document.querySelectorAll(".reveal");
  if (!targets.length) return;

  const reduced = window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  if (reduced || !("IntersectionObserver" in window)) {
    targets.forEach((el) => el.classList.add("is-in"));
    return;
  }

  document.documentElement.classList.add("js-ready");

  const observer = new IntersectionObserver(
    (entries) => {
      entries.forEach((entry) => {
        if (entry.isIntersecting) {
          entry.target.classList.add("is-in");
          observer.unobserve(entry.target);
        }
      });
    },
    { threshold: 0.08, rootMargin: "0px 0px -24px 0px" }
  );

  targets.forEach((el) => {
    const rect = el.getBoundingClientRect();
    if (rect.top < window.innerHeight * 0.92) {
      el.classList.add("is-in");
    } else {
      observer.observe(el);
    }
  });
}

function init() {
  document.querySelectorAll("[data-set-lang]").forEach((btn) => {
    btn.addEventListener("click", () => {
      setLang(btn.getAttribute("data-set-lang"));
    });
  });

  const themeBtn = document.getElementById("theme-toggle");
  if (themeBtn) {
    themeBtn.addEventListener("click", () => {
      setTheme(state.theme === "dark" ? "light" : "dark");
    });
  }

  const downloadIds = [
    ["hero-download-btn", INSTALLER.url],
    ["download-windows-btn", INSTALLER.url],
    ["hero-linux-deb", LINUX.deb.url],
    ["linux-block-deb", LINUX.deb.url],
    ["hero-linux-appimage", LINUX.appimage.url],
    ["linux-block-appimage", LINUX.appimage.url]
  ];
  downloadIds.forEach(([id, url]) => {
    const el = document.getElementById(id);
    if (el) el.setAttribute("href", url);
  });

  document.querySelectorAll("[data-copy]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const isApi = btn.id === "copy-api-btn";
      copyText(
        btn.getAttribute("data-copy") || "",
        btn,
        isApi ? "common.copy" : "common.copyCmd",
        isApi ? "toast.apiCopied" : "toast.cmdCopied"
      );
    });
  });

  document.querySelectorAll(".sha-copy-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      copyText(INSTALLER.sha256, btn, "hero.ctaCopyHash", "toast.hashCopied");
    });
  });

  document.querySelectorAll("[data-gallery]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.gallery = btn.getAttribute("data-gallery");
      renderGallery(true);
    });
  });
  wireTabKeyboard("gallery-tabs", "[data-gallery]", (btn) => {
    state.gallery = btn.getAttribute("data-gallery");
    renderGallery(true);
  });

  document.querySelectorAll("[data-cli]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.cli = btn.getAttribute("data-cli");
      renderCli(true);
    });
  });
  wireTabKeyboard("cli-tabs", "[data-cli]", (btn) => {
    state.cli = btn.getAttribute("data-cli");
    renderCli(true);
  });

  const cliCopyBtn = document.getElementById("cli-copy-btn");
  if (cliCopyBtn) {
    cliCopyBtn.addEventListener("click", () => {
      const item = CLI_DATA[state.cli] || CLI_DATA.probe;
      copyText(item.cmd, cliCopyBtn, "common.copyCmd", "toast.cmdCopied");
    });
  }

  applyTranslations();
  initScrollReveal();
}

if (document.readyState === "loading") {
  document.addEventListener("DOMContentLoaded", init);
} else {
  init();
}
