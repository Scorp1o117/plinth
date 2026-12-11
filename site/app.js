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

/* The published 0.1.9 installer. The link and the checksum live here once; the hero shows the short form
 * in mono and copies the whole digest, so the page and the copy button cannot drift apart. */
const INSTALLER = {
  url: "https://github.com/Scorp1o117/plinth/releases/download/v0.1.9/Plinth_0.1.9_x64-setup.exe",
  sha256: "72c092ead547711635b537bb6f53f0f353d151058b762bea73709e3e38fa8faf",
  bytes: 19667385
};

/* The 0.1.9 Linux packages, linked from the hero and the Linux install block. */
const LINUX = {
  deb: {
    url: "https://github.com/Scorp1o117/plinth/releases/download/v0.1.9/Plinth_0.1.9_amd64.deb",
    sha256: "eee563791cd3302d01710e11c5c76ab9c189c54ce07ef4f5a88fe66e66cc549a",
    bytes: 21948678
  },
  appimage: {
    url: "https://github.com/Scorp1o117/plinth/releases/download/v0.1.9/Plinth_0.1.9_amd64.AppImage",
    sha256: "624bd3d1804a9c8c964e24b52c94153c7d9a801587bb6475159765dfa12e2985",
    bytes: 105990648
  }
};

const I18N = {
  zh: {
    pageTitle: "Plinth — Windows 与 Linux 本地大模型一站式推理平台",
    pageDesc: "Plinth 是面向 Windows 与 Linux 的开源本地大模型推理平台（Rust + Tauri），选定 Hugging Face 模型后自动判断硬件兼容性、推荐并自由切换推理引擎、校验下载并提供固定本机地址 127.0.0.1:17870/v1",
    skip: "跳到正文",
    themeLabel: "切换深色或浅色主题",
    "nav.workflow": "工作流",
    "nav.interface": "界面预览",
    "nav.engines": "推理引擎",
    "nav.cli": "命令行",
    "nav.requirements": "系统要求",

    "hero.slabHeadline": "本地大模型的一站式底座",
    "hero.ctaPrimary": "下载 v0.1.9（Windows x64）",
    "hero.ctaNote": "安装包 18.8 MB · Windows 10/11 x64",
    "hero.ctaHashLabel": "SHA-256",
    "hero.ctaCopyHash": "复制 SHA-256",
    "hero.ctaReleases": "查看 v0.1.9 发布页",
    "hero.ctaLinux": "Linux 下载（deb / AppImage）",
    "hero.linuxNote": "Linux（Ubuntu 24.04+）",
    "hero.badgeReleased": "已发布 · v0.1.9",
    "hero.badgeZero": "零遥测 · 纯本地",
    "hero.title": "选好模型，交给 Plinth",
    "hero.lead": "在 Windows 与 Linux 上挑选任意 Hugging Face 模型，Plinth 仅读取文件头就能判断这台电脑能不能跑、推荐合适量化与推理引擎（也可自由切换与调参），随后断点续传校验下载、一键启动，并把稳定的本机接口统一交给所有聊天软件与编程 Agent",
    "hero.apiLabel": "统一本机地址",
    "hero.ctaStar": "查看源码 / Star",
    "hero.ctaIssues": "反馈与建议",

    "linux.title": "在 Linux 上安装",
    "linux.lead": ".deb 面向 Ubuntu / Debian 系，AppImage 不安装直接跑；两包都在下方，命令复制即可",
    "linux.ctaDeb": ".deb · 20.9 MB",
    "linux.ctaAppImage": "AppImage · 101.1 MB",
    "linux.debLabel": "Debian / Ubuntu 安装（装上 WebKitGTK 4.1 等运行时依赖）",
    "linux.appimageLabel": "不安装直接运行（需要 FUSE）",
    "linux.fuseLabel": "没有 FUSE 时解包后运行",
    "linux.fuseFallback": "仍起不来就先解包：",
    "linux.notes": "要求 Ubuntu 24.04+ 或 Debian 13+（glibc 2.39）；deb 里声明了 WebKitGTK 4.1 运行时依赖，GTK 3 写成 libgtk-3-0t64 | libgtk-3-0，所以 Ubuntu 24.04 上 apt 能正常解析并安装。AppImage 自带与显卡厂商无关的 GL/EGL 分发库（libEGL、libGL、libGLX、libGLdispatch），host 没装 libegl1 也能启动，并带上 usr/bin/plinth，在它的环境里 plinth --version 可以直接用。包本身没有签名，SHA-256 是完整性校验，校验值在发布页。从 0.1.7 起也能在应用内更新：AppImage 核对 latest.json 里的 SHA-256 与大小后替换自身，deb 只下载新包并给出 sudo apt install 命令（Plinth 不会运行 sudo）。更新清单旁的 latest.json.minisig 是清单签名，公钥发布在 https://plinth.sc117.org/updates/latest.json.pub，应用用它核对清单签名。Linux 已在 WSL2 的 Ubuntu 24.04 + RTX 4080 SUPER 上验证（构建、硬件识别、llama.cpp CUDA 冒烟、deb 安装与 AppImage 解包首屏），其他发行版与裸机未验，Strata/Basalt 启动仍按新功能看待。",
    "linux.notesLink": "0.1.9 发布说明",
    "linux.readmeLink": "README 的 Linux 一节",

    "common.copy": "复制地址",
    "common.copied": "已复制",
    "common.copyCmd": "复制命令",
    "toast.apiCopied": "已复制统一接口地址 http://127.0.0.1:17870/v1",
    "toast.cmdCopied": "已复制命令到剪贴板",
    "toast.hashCopied": "已复制安装包 SHA-256",
    "toast.copyFailed": "浏览器限制自动复制，请手动选中文本复制",

    "workflow.title": "从挑模型到接入应用，四步走通",
    "workflow.desc": "不用先下载几十 GB 试错，默认替你推荐省心起步，也保留模型、引擎与参数的全部自选空间",
    "workflow.s1.badge": "01 硬件预判",
    "workflow.s1.title": "先算显存，再决定下不下",
    "workflow.s1.body": "直接读取 Hugging Face 仓库的 GGUF / safetensors 文件头，结合本机显存、内存与磁盘空间给出流畅、较慢或放不下的结论",
    "workflow.s1.meta": "仅读文件头",
    "workflow.s1.meta2": "不浪费流量",
    "workflow.s2.badge": "02 推荐与自选",
    "workflow.s2.title": "自动推荐，模型引擎自由选",
    "workflow.s2.body": "自动挑选只是建议，你可以自由选择模型、量化文件与推理引擎；工作台会列出该模型可用的全部引擎随时切换，参数也可手动微调并存为多套配置",
    "workflow.s2.meta": "4 套引擎",
    "workflow.s2.meta2": "自由切换与多配置",
    "workflow.s3.badge": "03 校验下载",
    "workflow.s3.title": "断点续传与硬链接去重",
    "workflow.s3.body": "下载全程 SHA-256 校验，损坏文件自动隔离，已存在的本地模型文件夹可直接按内容寻址硬链接导入，不重复占空间",
    "workflow.s3.meta2": "磁盘预算守护",
    "workflow.s4.badge": "04 统一接口",
    "workflow.s4.title": "换模型不改端口，直接接入",
    "workflow.s4.body": "固定在 127.0.0.1:17870/v1 提供 OpenAI 与 Anthropic Messages 接口，直接对接 Cherry Studio、Chatbox、VS Code 与 Claude Code",
    "workflow.s4.meta2": "可选局域网密钥",

    "gallery.title": "桌面端真实界面一览",
    "gallery.desc": "切换上方语言或明暗主题，下方真机截图也会同步切换",
    "gallery.tabs.studio": "工作台",
    "gallery.tabs.monitor": "实时监控",
    "gallery.tabs.tuning": "显存预估与参数",
    "gallery.tabs.bench": "内建测速",
    "gallery.liveBadge": "真实后端截图",

    "engines.title": "四套推理引擎，按需下载与一键更新",
    "engines.desc": "Plinth 按显卡和模型家族推荐引擎：RTX 50 上普通 GGUF 是 PolyStrata、Strata、Basalt、llama.cpp，Basalt 原生包则 Basalt 优先；RTX 30/40 优先 PolyStrata，RTX 20 优先 Strata；GTX 10 与 V100 用 Strata 的 CUDA 12 包；RX 7000/9000 和 Strix Halo 优先 Strata，RX 6000 优先 llama.cpp，RX 5000 优先 PolyStrata；Intel Arc 的 Windows SYCL 包限 Battlemage G31；没有这些显卡或模型家族没人支持时用 llama.cpp。点击任意卡片查看适用范围、文件格式与真实校验状态",
    "engines.llama.badge": "兜底引擎",
    "engines.llama.short": "通用 GGUF 引擎，直接读取文件，覆盖绝大多数热门开源模型；Windows 上有 CPU、Vulkan 和 CUDA 12/13 版本，任何显卡都能跑，推荐顺序里的最后一项",
    "engines.strata.badge": "原生包",
    "engines.strata.short": "原生打包推理引擎；Windows 有 NVIDIA CUDA 12/13、AMD HIP（RX 6000/7000/9000）和 Intel Arc Battlemage G31 的 SYCL 包，已验证 Qwen4-35B-A3B，转换需用户确认；多卡机器上 GGUF 路线会去问构建本身并用 --layer-split auto 真的铺开，原生 .strata 包仍只用一张卡",
    "engines.polystrata.badge": "双分片",
    "engines.polystrata.short": "双分片直读引擎，直接把 GGUF 读进显存；Windows 有 NVIDIA CUDA 13 和 AMD HIP（RDNA 1-4 与核显）包，8 GB 显卡实测可跑，已验证 Qwen4-35B-A3B；映射 11.5 GB 的表，空闲内存紧张时从磁盘分页，Plinth 只提示不拦启动",
    "engines.basalt.badge": "Blackwell 原生包",
    "engines.basalt.short": "已验证 v0.7.1，不锁版本：其他版本或自行构建的 Basalt 也能直接导入或更新，Plinth 只校核来源与完整性，不兼容时展示引擎报错；只跑 RTX 50（Blackwell）；Basalt 原生包时推荐顺序第一，普通 GGUF 要先转换一次（Basalt 自己说这样更慢）；已验证 Qwen4-35B-A3B 并支持 MTP 草稿模型",
    "engines.spec.format": "文件格式",
    "engines.spec.scope": "模型范围",
    "engines.spec.update": "更新保护",
    "engines.spec.status": "当前状态",
    "engines.note": "所有推理引擎均按需下载并校验官方 SHA-256，不随安装包分发；Plinth 不锁引擎版本，其他版本或自行构建的引擎同样可以导入并启动，只校核来源与完整性，不兼容时展示引擎自己的报错；若新版本要求重新转换已生成文件，Plinth 会提前告知耗时与磁盘占用，绝不擅自后台转换",

    "features.title": "为日常顺手与工程可控而打磨",
    "features.desc": "原生 Tauri 2 + Rust 架构，无冗余框架，所有状态透明可查",
    "features.f1.badge": "新手引导",
    "features.f1.title": "8 步开箱向导",
    "features.f1.body": "首次打开自动扫描本机显卡与内存，按档位推荐入门模型，一路带你下载、试聊并把接口填进 Cherry Studio、VS Code 或 Claude Code",
    "features.f1.meta": "随时暂停与跳过",
    "features.f2.badge": "实时监控",
    "features.f2.title": "性能、显存与测速面板",
    "features.f2.body": "通过 NVML 每秒采样显卡显存、内存与 GPU 利用率，同步记录预填充速度、解码 tok/s、首字延迟与历史请求曲线，支持一键跑内建测速",
    "features.f2.meta": "历史记录可导出",
    "features.f3.badge": "安全更新",
    "features.f3.title": "引擎一键更新 + 应用自更新",
    "features.f3.body": "四套引擎都可检查更新并先做启动测试，失败自动保留旧版，随时可回滚；应用本体内建签名验证的自动更新通道",
    "features.f3.meta": "启动冒烟验证",
    "features.f4.badge": "内容寻址",
    "features.f4.title": "文件指纹去重与多套配置",
    "features.f4.body": "同一份权重只存一次，其余位置通过硬链接指向，避免磁盘重复占用；每个模型都可保存多组上下文长度、层数与 KV 缓存配置并按需自动加载",
    "features.f4.meta": "支持模型自动加载",
    "features.f5.badge": "局域网访问",
    "features.f5.title": "可选局域网共享，密钥托管",
    "features.f5.body": "默认仅监听本机 127.0.0.1，打开局域网访问后启用独立访问密钥保护；Hugging Face Token 与网关密钥统一存入操作系统凭据库（Windows 凭据管理器 / Linux 用户专用文件600），不写明文",
    "features.f5.meta": "默认关闭远程",
    "features.f6.badge": "中英双语",
    "features.f6.title": "简中 / English 与零遥测",
    "features.f6.body": "桌面界面完整支持简体中文与英文即时切换，明暗主题自适应；问题反馈附带脱敏预览，全程零埋点、零统计、不上传隐私",
    "features.f6.meta": "简中 / English",

    "cli.title": "随包附带 plinth.exe，专为 Agent 与脚本打造",
    "cli.desc": "与应用共用同一份模型库与端口设置，每条命令均支持 --json、稳定退出码与无交互执行",
    "cli.tabs.probe": "探测硬件与模型",
    "cli.tabs.download": "预检与下载",
    "cli.tabs.run": "启动与调用",
    "cli.tabs.bench": "测速与采样",
    "cli.tabs.status": "状态与停止",
    "cli.docLink": "完整 CLI 契约",
    "cli.c2": "无交互 stdin 提示",
    "cli.c3": "稳定退出码 0/1/2/3/4/5/6/64",
    "cli.c5": "内附 skills/plinth-cli 技能说明",

    "limits.title": "系统要求与现阶段坦诚说明",
    "limits.desc": "我们把边界和已知限制写在前面，方便你评估是否适合自己的设备",
    "limits.l1.badge": "平台与显卡",
    "limits.l1.title": "Windows x64 与 Linux x86_64，推荐 NVIDIA CUDA 显卡",
    "limits.l1.body": "提供 Windows 10/11 x64 与 Linux x86_64（Ubuntu 24.04 及以上，.deb / AppImage）两个版本，暂无 macOS；Windows 安装包为每用户目录安装，无需管理员权限，推荐使用 NVIDIA 显卡（CUDA）以获得最佳速度。Linux 版已在 Ubuntu 24.04（WSL2，RTX 4080 SUPER）上验证，要求 glibc 2.39（Ubuntu 24.04+ / Debian 13+），Debian 12 及更早跑不了这个构建",
    "limits.l1.meta": "Windows 每用户安装 · 免管理员",
    "limits.l1.meta2": "Ubuntu 24.04+ · glibc 2.39",
    "limits.l2.badge": "引擎范围",
    "limits.l2.title": "专用引擎的实测范围是 Qwen4-35B-A3B",
    "limits.l2.body": "三套引擎在 Plinth 里只在一台 RTX 5070 Ti 16 GB 机器上真跑过 Qwen4-35B-A3B；AMD、Intel 和 CUDA 12 的安装包只做到下载、校验和解压，没有在对应显卡上跑过，界面会照实说明；其他模型也可尝试，启动前会提示仅验证过 Qwen4-35B-A3B，能否运行由引擎决定，失败直接展示引擎报错；手动启动没有固定内存或显存下限，网关自动加载仍按可用内存与显存估算；转换会检查磁盘空间，Basalt 首次约 37 GB 转换需用户明确同意后才开始",
    "limits.l2.meta": "其他模型可尝试 · 透传引擎报错",
    "limits.l3.badge": "SmartScreen 提示",
    "limits.l3.title": "0.1.9 安装包未做代码签名，Linux 包也未签名",
    "limits.l3.body": "Windows 安装包没有 Authenticode 代码签名，首次运行会弹 SmartScreen，请先对照 Releases 页面核对安装包的 SHA-256 哈希，这个哈希就是完整性校验，确认一致后点击「更多信息 → 仍要运行」继续安装（Windows 的应用自更新带独立的更新包签名）；Linux 的 .deb 与 AppImage 同样没有签名，发布页有它们的 SHA-256 可核对。从 0.1.7 起 Linux 也能在应用内更新：AppImage 核对 latest.json 里的 SHA-256 与大小后替换自身，deb 只下载新包并给出 sudo apt install 命令（Plinth 不会运行 sudo）。更新器用 minisign 校验更新清单 latest.json，公钥发布在 https://plinth.sc117.org/updates/latest.json.pub，签名和清单一起发在更新通道上，签名对不上就停下；包本身仍未签名，所以 SHA-256 仍是安装文件的完整性校验。",
    "limits.l3.meta": "建议先核对 SHA-256",
    "limits.l4.badge": "版本与协议",
    "limits.l4.title": "v0.1.9 已发布，Apache-2.0 开源",
    "limits.l4.body": "0.1.9 已发布：Windows 安装包（18.8 MB，SHA-256 72c092ea…38fa8faf）、Linux .deb（20.9 MB）、AppImage（101.1 MB）都可从 Releases 页直接下载。这个版本只改了一件形状上的事：引擎实例变成一份放在模型库里的定义——<library>/instances/<alias>.json（schema 1）写别名、模型哈希（sha256，不是路径）、启动参数、auto_load、keep_warm、restart 和 queue，一个实例一个文件，两次启动不会互相改写同一条记录；两份定义可以同时跑在一个网关后面，用 plinth serve --instances 启动的网关按请求里的 model 分流 /v1，/i/<alias>/v1 由路径定住实例，/v1/models 只列出真能路由的 ID，不认识的名字回 404 model_not_found 并列出已知 ID 而不是去猜；plinth instance list|show|create|remove|start|stop|restart|logs|migrate 负责写定义和启停。running 要依次拿到健康回答、内核证实的端口归属和引擎要求时的预热，证不了的端口重试一次后失败（instance_port_unowned）；主动停止先走引擎自己的方案，然后才收进程树、释放端口和模型的文件锁；崩溃会留下引擎自己最后那行错误和退出码，restart.mode 默认 no，选 on_failure 时按 5/20/60 秒退避重启同一次启动。记录里写的是哈希，换掉的文件在子进程出现之前就是 instance_model_mismatch。0.1.7 的安装在更新后的第一次启动迁移成 <library>/instances/default.json，先把 settings.json、desktop-ui.json 和 autoload.json 复制进备份目录，0.1.x 的文件一个都不改不搬不删，旧路由照常驱动 default。运行管理页面（#/instances）列出每份定义，能启动、停止、重启一个，并给出日志尾部和运行目录，但还不能创建和删除；桌面端的聊天仍然服务工作区的模型，从页面启动的实例监听自己的回环端口。顺带修好：llama.cpp 构建现在也能被 installed_builds、plinth instance create 和迁移看到（#179），启动会绑定记录点名的卡。没有 macOS 构建。已知限制：一张很小的 CUDA 上下文可能留在 0 号卡上；这个版本只有 llama.cpp 走引擎契约，别的引擎的实例以 engine_unavailable 拒绝；这个版本是按两个实例做的、也是按两个实例测的，没有实例间的调度，也不会按显存估算拒绝启动；页面里不能创建也不能删除；桌面端自己的聊天还没有接到实例上；签名引擎清单尚未发布、内置的是测试密钥。全部源码在 GitHub 以 Apache-2.0 协议开放，欢迎审阅、自行编译或提 Issue",
    "limits.l4.meta": "欢迎 Star 与反馈",
    "limits.l5.badge": "应用控制策略",
    "limits.l5.title": "智能应用控制会拦下未签名的引擎",
    "limits.l5.body": "引擎二进制没有 Authenticode 签名，Windows 的安全策略（智能应用控制开着或在评估模式里、WDAC 或 AppLocker 策略，或把下载当成病毒的杀毒软件）会拒绝为它创建进程，日志里的「应用程序控制策略已阻止此文件」和 os error 4551 说的就是这件事：被拦的是引擎文件，不是模型、下载或者 Plinth。Plinth 现在会在报错里直接说明并给出被拦的路径，启动前也在引擎卡片和准备页提示。处理方式任选一种：到「Windows 安全中心 → 应用和浏览器控制 → 智能应用控制」关掉它（关掉后不重装 Windows 就打不开，评估模式是中间的选项）；如果你管理 WDAC（App Control for Business）或 AppLocker 策略，在那条策略里给引擎目录加一条允许规则——智能应用控制本身没有允许列表，只有开、评估、关三种状态，家庭版 Windows 也没有策略编辑器，所以对它没有可以加规则的地方；或者把模型库换到策略不覆盖的盘上。",
    "limits.l5.meta": "报错会直接说明原因",

    "cta.badge": "v0.1.9 已发布",
    "cta.title": "Plinth 0.1.9 已经发布，下载安装或直接参与反馈",
    "cta.desc": "Windows 与 Linux x86_64 安装包在 Releases 页可以直接下载，遇到兼容或使用问题也欢迎在 Issues 里告诉我们",
    "cta.releases": "Releases（v0.1.9 已发布）",
    "cta.star": "GitHub Star",
    "cta.issues": "提交问题 / 建议",

    "footer.meta": "Apache-2.0 开源协议 · Resource Han Rounded（SIL OFL 1.1）· 纯静态零遥测",
    "footer.issues": "问题反馈",
    "footer.notes": "0.1.9 发布说明",
    "footer.cli": "Agent CLI 文档"
  },
  en: {
    pageTitle: "Plinth — Windows and Linux local LLM base",
    pageDesc: "Plinth is an open-source local LLM platform for Windows and Linux (Rust + Tauri). Check hardware fit from headers, pick or switch engines freely, download with SHA-256 verification, and serve 127.0.0.1:17870/v1.",
    skip: "Skip to content",
    themeLabel: "Toggle light or dark theme",
    "nav.workflow": "Workflow",
    "nav.interface": "Interface",
    "nav.engines": "Engines",
    "nav.cli": "Agent CLI",
    "nav.requirements": "Requirements",

    "hero.slabHeadline": "one base for every local engine.",
    "hero.ctaPrimary": "Download v0.1.9 (Windows x64)",
    "hero.ctaNote": "18.8 MB installer · Windows 10/11 x64",
    "hero.ctaHashLabel": "SHA-256",
    "hero.ctaCopyHash": "Copy SHA-256",
    "hero.ctaReleases": "v0.1.9 release page",
    "hero.ctaLinux": "Linux download (deb / AppImage)",
    "hero.linuxNote": "Linux (Ubuntu 24.04+)",
    "hero.badgeReleased": "Released · v0.1.9",
    "hero.badgeZero": "Zero Telemetry · Local",
    "hero.title": "pick a model. plinth runs it.",
    "hero.lead": "Pick any Hugging Face model on Windows or Linux. Plinth inspects file headers to judge hardware fit before downloading, recommends a quant and engine you can override anytime, verifies every byte by SHA-256, and serves one fixed local API for all your chat apps and coding agents.",
    "hero.apiLabel": "Fixed local endpoint",
    "hero.ctaStar": "Source & Star",
    "hero.ctaIssues": "Issues & Feedback",

    "linux.title": "Install on Linux",
    "linux.lead": "The .deb is for Ubuntu and Debian derivatives; the AppImage runs without installing. Both packages are below — copy a command and go.",
    "linux.ctaDeb": ".deb · 20.9 MB",
    "linux.ctaAppImage": "AppImage · 101.1 MB",
    "linux.debLabel": "Debian / Ubuntu install (pulls in the WebKitGTK 4.1 runtime and friends)",
    "linux.appimageLabel": "Run without installing (needs FUSE)",
    "linux.fuseLabel": "No FUSE? Extract, then run",
    "linux.fuseFallback": "If that still will not start, extract first:",
    "linux.notes": "Needs Ubuntu 24.04+ or Debian 13+ (glibc 2.39); the deb declares its WebKitGTK 4.1 runtime dependencies and names GTK 3 as libgtk-3-0t64 | libgtk-3-0, so apt resolves it on Ubuntu 24.04. The AppImage bundles the vendor-neutral GL/EGL dispatch libraries (libEGL, libGL, libGLX, libGLdispatch), so a host without libegl1 still starts it, and it carries usr/bin/plinth, so plinth --version works from its environment. The packages themselves are unsigned and the SHA-256 is the integrity check — digests are on the release page. From 0.1.7 Linux updates in the app too: the AppImage checks the SHA-256 and size in latest.json and replaces itself, and a deb is only downloaded with the sudo apt install command shown (Plinth never runs sudo). The manifest's detached latest.json.minisig is verified against the public key published at https://plinth.sc117.org/updates/latest.json.pub. Linux was verified on Ubuntu 24.04 under WSL2 with an RTX 4080 SUPER (release build, hardware detection, llama.cpp CUDA smoke run, deb install and AppImage extract with the GUI); other distributions and bare-metal installs are not exercised yet, and Strata/Basalt starts on Linux are still best-effort.",
    "linux.notesLink": "0.1.9 release notes",
    "linux.readmeLink": "README: On Linux",

    "common.copy": "Copy URL",
    "common.copied": "Copied",
    "common.copyCmd": "Copy command",
    "toast.apiCopied": "Copied http://127.0.0.1:17870/v1",
    "toast.cmdCopied": "Command copied to clipboard",
    "toast.hashCopied": "Installer SHA-256 copied",
    "toast.copyFailed": "Clipboard blocked by browser. Copy the text manually.",

    "workflow.title": "from hugging face to local api.",
    "workflow.desc": "Check fit before downloading, start with sensible recommendations, and keep full control over models, engines, and tuning.",
    "workflow.s1.badge": "01 FIT CHECK",
    "workflow.s1.title": "Judge fit from headers first",
    "workflow.s1.body": "Reads GGUF and safetensors headers directly to estimate VRAM, RAM, and context fit against your GPU before downloading a single weight file.",
    "workflow.s1.meta": "Header-only probe",
    "workflow.s1.meta2": "Zero wasted bandwidth",
    "workflow.s2.badge": "02 YOUR CHOICE",
    "workflow.s2.title": "Smart defaults, full user control",
    "workflow.s2.body": "Auto-selection is only a recommendation. Pick your model, quant file, and any compatible engine listed in the workbench, tune parameters manually, and save multiple profiles.",
    "workflow.s2.meta": "4 engines",
    "workflow.s2.meta2": "Saved profiles",
    "workflow.s3.badge": "03 VERIFIED STORE",
    "workflow.s3.title": "Resumable fetch & hardlink dedup",
    "workflow.s3.body": "Every download is resumable and SHA-256 verified with quarantine on corruption. Existing local folders import via content-addressed hardlinks without copying.",
    "workflow.s3.meta2": "Disk budget guards",
    "workflow.s4.badge": "04 FIXED API",
    "workflow.s4.title": "One stable local address",
    "workflow.s4.body": "Serves OpenAI-compatible and Anthropic Messages endpoints at 127.0.0.1:17870/v1. Switch models freely without reconfiguring Cherry Studio, VS Code, or Claude Code.",
    "workflow.s4.meta2": "Optional LAN key",

    "gallery.title": "inside the desktop app.",
    "gallery.desc": "Real Windows desktop captures. Toggle language or light/dark theme above to switch screenshots live.",
    "gallery.tabs.studio": "Studio",
    "gallery.tabs.monitor": "Live Monitor",
    "gallery.tabs.tuning": "VRAM & Tuning",
    "gallery.tabs.bench": "Benchmark",
    "gallery.liveBadge": "Real backend capture",

    "engines.title": "four engines, on demand.",
    "engines.desc": "Plinth recommends engines by graphics card and model family: on an RTX 50 a plain GGUF goes PolyStrata, Strata, Basalt, then llama.cpp, while a native Basalt pack puts Basalt first; RTX 30/40 favors PolyStrata and RTX 20 favors Strata; a GTX 10 or V100 uses Strata's CUDA 12 package; RX 7000/9000 and Strix Halo favor Strata, RX 6000 favors llama.cpp, and RX 5000 favors PolyStrata; Intel Arc uses Vulkan unless its target matches the Windows SYCL package of Strata (Battlemage G31); llama.cpp alone when no package covers the card or the model family. Select any card for its file format, verified scope and update guarantees.",
    "engines.llama.badge": "FALLBACK",
    "engines.llama.short": "General GGUF engine reading files directly for most popular open models; Windows builds for CPU, Vulkan and CUDA 12/13 run on any card; the last entry of the recommended order.",
    "engines.strata.badge": "NATIVE",
    "engines.strata.short": "Native pack engine; Windows packages for NVIDIA CUDA 12/13, AMD HIP (RX 6000/7000/9000) and Intel Arc Battlemage G31 SYCL, verified on Qwen4-35B-A3B with explicit conversion consent; on a multi-card PC the GGUF route asks the build itself and really splits with --layer-split auto, while the native .strata pack stays on one card.",
    "engines.polystrata.badge": "DUAL-SHARD",
    "engines.polystrata.short": "Dual-shard direct engine that reads the GGUF files in place; Windows packages for NVIDIA CUDA 13 and AMD HIP (RDNA 1 to 4 and Strix Halo), measured on an 8 GB card, verified on Qwen4-35B-A3B; it maps an 11.5 GB table and pages it from disk when free RAM is short, and Plinth warns instead of refusing.",
    "engines.basalt.badge": "BLACKWELL NATIVE",
    "engines.basalt.short": "Verified on v0.7.1, not locked to it: another version or your own Basalt build imports or updates the same way, and Plinth only checks the source and the integrity, showing the engine's own error when it is incompatible. Runs on an RTX 50 (Blackwell) only; first in the order for a native Basalt pack, and a plain GGUF is converted first (Basalt calls that pack slower); verified on Qwen4-35B-A3B with MTP draft support.",
    "engines.spec.format": "Format",
    "engines.spec.scope": "Model scope",
    "engines.spec.update": "Update safety",
    "engines.spec.status": "Status",
    "engines.note": "All engines download on demand with official SHA-256 verification and are never bundled. Plinth does not lock an engine version: another version or a build of your own imports and starts the same way, checked for source and integrity only, and an incompatible one shows the engine's own error. If a new build requires reconverting existing packs, Plinth reports disk and time cost up front and never converts automatically.",

    "features.title": "built for daily use and control.",
    "features.desc": "Native Rust and Tauri 2 desktop architecture with no heavy front-end framework and transparent local state.",
    "features.f1.badge": "ONBOARDING",
    "features.f1.title": "8-step guided setup",
    "features.f1.body": "Scans your GPU and RAM on first launch, recommends starter tiers for your PC, tests chat live, and gives copy-paste setup steps for popular clients.",
    "features.f1.meta": "Pause or skip anytime",
    "features.f2.badge": "TELEMETRY",
    "features.f2.title": "Live monitor & built-in benchmark",
    "features.f2.body": "Samples NVML VRAM, system RAM, and GPU load every second alongside live prefill/decode tok/s, TTFT, request history, and one-click speed benchmarks.",
    "features.f2.meta": "Exportable history",
    "features.f3.badge": "UPDATES",
    "features.f3.title": "Safe engine updates & self-updater",
    "features.f3.body": "All four engines update in one click with a startup smoke test before switching and instant rollback. The desktop app ships a separately signed self-updater.",
    "features.f3.meta": "Smoke-tested switch",
    "features.f4.badge": "STORAGE",
    "features.f4.title": "Content-addressed store & profiles",
    "features.f4.body": "Identical blobs are stored once by SHA-256 and shared via hardlinks. Save multiple context, offload, and KV-cache profiles per model with optional auto-load.",
    "features.f4.meta": "Auto-load ready",
    "features.f5.badge": "SECURITY",
    "features.f5.title": "Optional LAN access with keys",
    "features.f5.body": "Loopback-only by default. Enabling LAN mode adds access-key protection while storing HF tokens and keys in the operating system's credential store (Windows Credential Manager on Windows, user-only files on Linux) rather than plain files.",
    "features.f5.meta": "Remote off by default",
    "features.f6.badge": "BILINGUAL",
    "features.f6.title": "English / Chinese & zero telemetry",
    "features.f6.body": "Full Simplified Chinese and English UI with light and dark Basalt Period themes. Issue reports redact secrets with a preview first. Zero analytics or tracking.",
    "features.f6.meta": "EN / 简体中文",

    "cli.title": "command line for agents.",
    "cli.desc": "plinth.exe ships beside the desktop app, sharing your library and port with --json output and deterministic exit codes.",
    "cli.tabs.probe": "Probe HW & Hub",
    "cli.tabs.download": "Dry-Run & Fetch",
    "cli.tabs.run": "Run & Query API",
    "cli.tabs.bench": "Bench & Metrics",
    "cli.tabs.status": "Status & Stop",
    "cli.docLink": "Full CLI contract",
    "cli.c2": "Zero stdin prompts",
    "cli.c3": "Stable exit codes 0/1/2/3/4/5/6/64",
    "cli.c5": "Ships with skills/plinth-cli",

    "limits.title": "requirements & honest notes.",
    "limits.desc": "Clear boundaries up front so you know exactly what 0.1.9 supports today.",
    "limits.l1.badge": "PLATFORM",
    "limits.l1.title": "Windows x64 and Linux x86_64, NVIDIA CUDA recommended",
    "limits.l1.body": "Ships for Windows 10/11 x64 and Linux x86_64 (Ubuntu 24.04 or newer, .deb and AppImage); there is no macOS build yet. The Windows installer is per-user and needs no administrator rights. An NVIDIA CUDA GPU is recommended. Linux was verified on Ubuntu 24.04 (WSL2, RTX 4080 SUPER) and needs glibc 2.39 (Ubuntu 24.04+ / Debian 13+); Debian 12 or older will not run this build.",
    "limits.l1.meta": "Windows: per-user, no admin",
    "limits.l1.meta2": "Ubuntu 24.04+ · glibc 2.39",
    "limits.l2.badge": "ENGINE SCOPE",
    "limits.l2.title": "Specialist engines were tested with Qwen4-35B-A3B",
    "limits.l2.body": "In Plinth the three engines were really run on Qwen4-35B-A3B only, on one RTX 5070 Ti 16 GB PC; the AMD, Intel and CUDA 12 packages were downloaded, checked and unpacked here but not run on their cards, and the UI says so. Other models can also be tried: Plinth warns before launch, lets the engine decide, and surfaces its own error on failure. Manual starts have no fixed RAM or VRAM floor. Gateway auto-load still checks available memory against the estimate. Conversion checks disk space, and Basalt's ~37 GB first conversion waits for explicit consent.",
    "limits.l2.meta": "Other models allowed · Engine decides",
    "limits.l3.badge": "SMARTSCREEN",
    "limits.l3.title": "0.1.9 installer is not code-signed; Linux packages are unsigned too",
    "limits.l3.body": "The Windows installer has no Authenticode signature, so SmartScreen will show a warning on first run. Verify the SHA-256 of the file against the release page — that digest is the integrity check — then choose More info -> Run anyway. Windows app updates carry a separate package signature. The Linux .deb and AppImage are unsigned as well, with their SHA-256 digests on the release page. From 0.1.7 Linux updates in the app too: the AppImage checks the SHA-256 and size in latest.json and replaces itself, and a deb is downloaded with the sudo apt install command shown (Plinth never runs sudo). The updater verifies the manifest latest.json against its detached latest.json.minisig with the public key published at https://plinth.sc117.org/updates/latest.json.pub, and the channel publishes the manifest, its signature and the key together; a signature that does not verify stops the update. The packages themselves are still unsigned, so the SHA-256 stays the integrity check.",
    "limits.l3.meta": "Verify SHA-256 first",
    "limits.l4.badge": "STATUS & LICENSE",
    "limits.l4.title": "v0.1.9 released, Apache-2.0 open source",
    "limits.l4.body": "0.1.9 is released: the Windows installer (18.8 MB, SHA-256 72c092ea…38fa8faf), the Linux .deb (20.9 MB) and AppImage (101.1 MB) all download straight from the release page. This version changes one shape: an engine instance becomes a definition in the model library — <library>/instances/<alias>.json (schema 1) holds the alias, the model's sha256 (not a path), the launch parameters, auto_load, keep_warm, restart and queue, one file per instance so two starts never rewrite one record; two definitions run at once behind one gateway, and a gateway started with plinth serve --instances routes /v1 by the request's model, fixes an instance by path under /i/<alias>/v1, lists in /v1/models exactly the IDs that route, and answers an unknown name with 404 model_not_found and the known IDs instead of a guess; plinth instance list|show|create|remove|start|stop|restart|logs|migrate writes and drives them. running is published only after the health answer, the port ownership the kernel reports and the engine's warmup; an unproven port is retried once and then fails (instance_port_unowned). A stop follows the engine's own plan before the tree, the port and the model's file locks; a crash keeps the engine's own last line and exit code, and restart.mode (default no) can restart the same launch with 5/20/60-second backoff. The record names a sha256, so a replaced file is instance_model_mismatch before any child exists. A 0.1.7 install migrates once into <library>/instances/default.json after copying settings.json, desktop-ui.json and autoload.json into a backup folder; no 0.1.x file is edited, moved or deleted, and the 0.1.7 routes drive default. The Instances page (#/instances) lists every definition, starts, stops and restarts one and shows the log tail and the run folder, but cannot create or remove; the desktop chat still serves the workspace model, and an instance started from the page listens on its own loopback port. Fixed: installed_builds, plinth instance create and the migration now find a llama.cpp build (#179), and a start binds the cards its record names. There is no macOS build. Known limits: a small CUDA context can stay on device 0; only llama.cpp is served through the engine contract, so an instance of another engine is refused with engine_unavailable; two instances are what this version is built and tested for, with no scheduling between instances and no refusal on a memory estimate; the page cannot create or remove a definition; the desktop's own chat is not routed to instances yet; the signed engine list is not published and its compiled-in key is a test key. Full source is open under Apache-2.0 on GitHub.",
    "limits.l4.meta": "Star or open an issue",
    "limits.l5.badge": "APP CONTROL POLICY",
    "limits.l5.title": "Smart App Control blocks unsigned engines",
    "limits.l5.body": "The engine binaries carry no Authenticode signature, so Windows' security policy (Smart App Control on or in evaluation mode, a WDAC or AppLocker policy, or an antivirus that quarantined the download) refuses to create the process: \"this file has been blocked by your application control policy\" and os error 4551 are about the engine file, not about the model, the download or Plinth. Plinth now says that in the error and names the blocked path, and warns on the engine card and the prepare page before a start. Fix it with any one of: turn Smart App Control off in Windows Security, App & browser control (Windows cannot turn it back on without reinstalling; evaluation mode is the middle setting); if you administer a WDAC (App Control for Business) or AppLocker policy, add an allow rule for the engine folder in that policy; Smart App Control has no allowlist (only on, evaluation and off) and family editions of Windows have no policy editor, so no such rule applies to it; or move the model library to a drive that policy does not cover.",
    "limits.l5.meta": "The error names the cause",

    "cta.badge": "v0.1.9 released",
    "cta.title": "0.1.9 is out: download it, or tell us what to fix.",
    "cta.desc": "Windows and Linux x86_64 packages are on the release page. Compatibility and usage problems are welcome in Issues.",
    "cta.releases": "Releases (v0.1.9 released)",
    "cta.star": "Star on GitHub",
    "cta.issues": "Open an Issue",

    "footer.meta": "Apache-2.0 License · Resource Han Rounded (SIL OFL 1.1) · Pure static, zero telemetry",
    "footer.issues": "Issues",
    "footer.notes": "0.1.9 Release Notes",
    "footer.cli": "Agent CLI Docs"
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
      title: "工作台 · 一眼看清运行状态与接口地址",
      desc: "玄武岩主卡集中呈现当前模型、显存占用、实时生成速度与停止/对话入口，下方一键复制固定网关地址",
      alt: "Plinth 桌面端工作台界面，显示运行中的 Qwen3-0.6B 模型、实时生成速度与统一本机接口地址"
    },
    en: {
      title: "Studio · Live status, speed, and fixed API in one view",
      desc: "The signature basalt slab surfaces the active model, VRAM usage, generation speed, and controls, paired with a one-click local endpoint copy bar.",
      alt: "Plinth desktop Studio view showing Qwen3-0.6B running on llama.cpp with live VRAM metrics and fixed 127.0.0.1:17870/v1 endpoint"
    }
  },
  monitor: {
    images: {
      zh: { light: "./assets/screenshots/monitor-zh-light.png", dark: "./assets/screenshots/monitor-zh-dark.png" },
      en: { light: "./assets/screenshots/monitor-en-light.png", dark: "./assets/screenshots/monitor-zh-dark.png" }
    },
    meta: "NVML 1 Hz · 332–497 tok/s · Context Telemetry",
    zh: {
      title: "实时监控 · 速度、上下文与显卡占用一目了然",
      desc: "每秒通过 NVML 采样显存、内存与 GPU 利用率，实时追踪当前请求生成速度与上下文窗口占用比例",
      alt: "Plinth 实时监控界面，显示 llama.cpp 推理速度、上下文占用以及 NVML 显存与显卡利用率数据"
    },
    en: {
      title: "Live Monitor · Throughput, context window, and NVML metrics",
      desc: "Tracks prefill/generation tok/s, time to first token, context window usage, and real-time GPU VRAM, RAM, and utilization.",
      alt: "Plinth Live Monitor screen displaying tok/s speed metrics, context window bar, and NVML GPU VRAM utilization"
    }
  },
  tuning: {
    images: {
      zh: { light: "./assets/screenshots/tuning-light.png", dark: "./assets/screenshots/tuning-dark.png" },
      en: { light: "./assets/screenshots/tuning-light.png", dark: "./assets/screenshots/tuning-dark.png" }
    },
    meta: "Profiles · KV Cache · Flash Attention · Live CLI",
    zh: {
      title: "显存预估与参数 · 保存配置并预览真实启动命令",
      desc: "调整上下文长度、显卡层数、KV 缓存精度与 Flash Attention 时实时重算显存拆分，并在右侧透明展示实际执行的引擎命令",
      alt: "Plinth 运行选项与显存预估界面，展示参数滑块、显存拆分条和实时启动命令预览"
    },
    en: {
      title: "VRAM Estimate & Tuning · Saved profiles and transparent launch args",
      desc: "Adjust context length, GPU layers, KV cache precision, and Flash Attention with live VRAM breakdown and the exact engine command line.",
      alt: "Plinth tuning view showing saved profiles, context and GPU layer sliders, VRAM estimate breakdown, and launch command preview"
    }
  },
  bench: {
    images: {
      zh: { light: "./assets/screenshots/bench-light.png", dark: "./assets/screenshots/bench-dark.png" },
      en: { light: "./assets/screenshots/bench-light.png", dark: "./assets/screenshots/bench-dark.png" }
    },
    meta: "Prefill 18509 tok/s · Decode 526 tok/s · TTFT 29 ms",
    zh: {
      title: "内建测速与硬件总览 · 同机横向对比不同引擎与配置",
      desc: "环形图直观呈现显存与内存分配及去重节省空间，一键测出预填充、解码速度与首字延迟，方便对比不同引擎和参数组合",
      alt: "Plinth 内建测速与硬件总览界面，包含显存与内存环形图、去重统计和测速结果"
    },
    en: {
      title: "Built-in Benchmark · Compare engines and configs side by side",
      desc: "Inspect VRAM and RAM ring breakdowns, content-addressed deduplication savings, and repeatable prefill, decode, and TTFT benchmarks.",
      alt: "Plinth workspace benchmark view showing VRAM and memory ring charts, deduplication stats, and prefill/decode speed results"
    }
  }
};

const ENGINE_DATA = {
  llama: {
    name: "llama.cpp",
    badgeClass: "pill-badge--sage",
    zh: {
      badge: "兜底引擎",
      desc: "Plinth 的兜底推理引擎：直接加载标准 GGUF 模型文件，无需格式转换，适合从 0.5B 到 30B+ 的主流开源对话、代码与视觉模型，支持一键检查更新、启动前冒烟验证与随时回退上一版本。RTX 50 上排在 Basalt、PolyStrata、Strata 之后，没有 NVIDIA 显卡或模型不是这三者验证过的架构时默认用它",
      format: "GGUF 直接读取",
      scope: "绝大多数 Hugging Face GGUF",
      update: "冒烟测试通过才切换，可回滚",
      status: "兜底引擎 · 推荐顺序最后"
    },
    en: {
      badge: "FALLBACK",
      desc: "Plinth's fallback inference engine: loads standard GGUF models directly with zero conversion, covering mainstream chat, code, and vision models with smoke-tested one-click updates and rollback. On an RTX 50 it comes after Basalt, PolyStrata and Strata, and it is the default on a PC without an NVIDIA card or for a model the three specialists were not built for.",
      format: "GGUF direct read",
      scope: "Most Hugging Face GGUF repos",
      update: "Smoke-tested before switch",
      status: "Fallback · last in the order"
    }
  },
  strata: {
    name: "Strata",
    badgeClass: "pill-badge--mist",
    zh: {
      badge: "原生包",
      desc: "原生打包推理引擎，目前在测试机 RTX 5070 Ti 16 GB 上保证兼容 Qwen4-35B-A3B（SC117 文件集）；双卡时 GGUF 路线会问构建本身接不接受 --layer-split（--help 从不打印它），答案是是就用 --layer-split auto 把层铺到选中的卡上，原生 .strata 包仍只用一张卡；其他模型也可自由尝试，启动前会提示仅在 Qwen4-35B-A3B 上验证过，能否运行由引擎决定，失败直接展示引擎报错，格式转换需用户确认空间与耗时",
      format: "Native 转换包",
      scope: "已验证 Qwen4-35B-A3B · 可试其他模型",
      update: "变更转换工具时提前提示",
      status: "默认开放 · 保留磁盘安全检查"
    },
    en: {
      badge: "NATIVE",
      desc: "Native-pack inference engine verified on Qwen4-35B-A3B (SC117 file set) on an RTX 5070 Ti 16 GB PC. On a multi-card PC the GGUF route asks the build itself whether it takes --layer-split (its --help never prints it), and a yes spreads the layers with --layer-split auto over the chosen cards; the native .strata pack still uses one card. Other models can also be tried after a pre-launch notice; the engine decides whether it runs and its own error is surfaced on failure. Conversions require explicit user confirmation.",
      format: "Native converted pack",
      scope: "Verified: Qwen4-35B-A3B · Others open",
      update: "Warns before reconversion",
      status: "Open by default · Disk guard active"
    }
  },
  polystrata: {
    name: "PolyStrata",
    badgeClass: "pill-badge--lavender",
    zh: {
      badge: "双分片",
      desc: "双分片直读引擎，无需事先格式转换；它把约 11.5 GB 的逐层表映射进内存，空闲内存低于验证时的约 12 GB 就从磁盘分页，Plinth 只提示不拦启动；目前在单台 RTX 5070 Ti 16 GB 机器上保证兼容 Qwen4-35B-A3B（SC117 文件集），其他模型也可尝试，启动前提示仅验证过 Qwen4-35B-A3B，能否运行由引擎决定，失败直接展示引擎报错",
      format: "双分片直接读取",
      scope: "已验证 Qwen4-35B-A3B · 可试其他模型",
      update: "支持一键更新与版本回退",
      status: "默认开放 · 映射 11.5 GB 逐层表"
    },
    en: {
      badge: "DUAL-SHARD",
      desc: "Dual-shard direct-read engine with no pre-conversion; it maps an 11.5 GB per-layer table and pages it from disk when free RAM is below the about 12 GB the verified run had, so Plinth warns rather than refusing. Guaranteed on Qwen4-35B-A3B (SC117 set) on one RTX 5070 Ti 16 GB PC; other models can be tried after a pre-launch notice, with the engine deciding and its own error shown on failure.",
      format: "Dual-shard direct read",
      scope: "Verified: Qwen4-35B-A3B · Others open",
      update: "One-click update & rollback",
      status: "Open by default · maps an 11.5 GB table"
    }
  },
  basalt: {
    name: "Basalt",
    badgeClass: "pill-badge--sand",
    zh: {
      badge: "Blackwell 原生包",
      desc: "默认开放可选，不锁引擎版本：v0.7.1 已验证，内置校验值只用来核对下载的来源与完整性，并不限定你要用哪个构建；其他版本或自行构建的 Basalt 同样能导入或一键更新，不兼容时展示引擎报错。目前在 RTX 5070 Ti 16 GB 上验证过 Qwen4-35B-A3B 并支持 MTP 草稿模型（约 0.3 GB 显存）；其他模型也可尝试，启动前提示仅验证过 Qwen4-35B-A3B 并展示引擎报错，保留磁盘检查，首次约 37 GB 转换需用户明确同意后开始",
      format: ".basalt 包 + MTP 草稿",
      scope: "已验证 Qwen4-35B-A3B · 可试其他模型",
      update: "已验证 v0.7.1 · 不锁版本，其他构建可导入",
      status: "默认开放 · 首次转换需确认"
    },
    en: {
      badge: "BLACKWELL NATIVE",
      desc: "Open by default, with no version lock: v0.7.1 is verified, and the checksum Plinth carries only confirms the source and integrity of a download, it does not decide which build you use. Another version or your own Basalt build imports or one-click updates the same way, with the engine's own error shown when it is incompatible. Verified on Qwen4-35B-A3B with MTP draft support (~0.3 GB VRAM) on an RTX 5070 Ti 16 GB. First in Plinth's order for a native Basalt pack on an RTX 50 (compute capability 12.x); other models can be tried after a pre-launch notice, surfacing the engine's own error on failure; disk checks remain and the ~37 GB first conversion waits for explicit consent.",
      format: ".basalt pack + MTP drafter",
      scope: "Verified: Qwen4-35B-A3B · Others open",
      update: "Verified on v0.7.1 · no version lock, other builds import",
      status: "Open by default · Consent to convert"
    }
  }
};

const CLI_DATA = {
  probe: {
    exitCode: "exit 0",
    cmd: "plinth hw --json\nplinth hub probe Qwen/Qwen3-0.6B-GGUF --quick --json",
    out: '{\n  "schema": 1,\n  "cpu": {\n    "name": "8-Core x64 CPU",\n    "physical_cores": 8,\n    "logical_cores": 16,\n    "max_mhz": 4700\n  },\n  "cuda_driver_version": "13.5",\n  "gpus": [{\n    "name": "NVIDIA GeForce RTX 5070 Ti",\n    "vendor": "nvidia",\n    "vram_total_mib": 16303,\n    "vram_free_mib": 13652,\n    "compute_capability": "12.0",\n    "integrated": false\n  }],\n  "memory": {\n    "total_bytes": 33929129984,\n    "free_bytes": 16761458688\n  },\n  "os": { "name": "Windows 11", "arch": "x86_64" },\n  "probe_ms": 852,\n  "…": "…"\n}',
    zh: {
      cmdTitle: "PowerShell · 探测本机与 Hugging Face 仓库",
      cmdNote: "仅读取 GGUF / safetensors 文件头，不下载模型本体，适合 Claude Code、Codex 与自动化脚本直接判断",
      outTitle: "plinth hw --json 输出节选 (stdout)",
      outNote: "%LOCALAPPDATA%\\Plinth\\plinth.exe · 设置里可一键加入用户 PATH"
    },
    en: {
      cmdTitle: "PowerShell · Probe hardware and Hugging Face repo",
      cmdNote: "Reads GGUF and safetensors headers only without downloading weights. Ideal for Claude Code, Codex, and CI scripts.",
      outTitle: "plinth hw --json excerpt (stdout)",
      outNote: "%LOCALAPPDATA%\\Plinth\\plinth.exe · Optional user PATH toggle in Settings"
    }
  },
  download: {
    exitCode: "exit 0 / 2",
    cmd: "plinth download Qwen/Qwen3-0.6B-GGUF `\n  Qwen3-0.6B-Q8_0.gguf --dry-run --json\n\nplinth download Qwen/Qwen3-0.6B-GGUF `\n  Qwen3-0.6B-Q8_0.gguf --json",
    out: '{\n  "schema": 1,\n  "dry_run": true,\n  "repo": "Qwen/Qwen3-0.6B-GGUF",\n  "revision": "main",\n  "file": "Qwen3-0.6B-Q8_0.gguf",\n  "bytes": 639446688,\n  "already_in_store": false,\n  "would_write_bytes": 639446688,\n  "guards": {\n    "ok": true,\n    "needed_bytes": 639446688,\n    "reserve_bytes": 1073741824,\n    "budget": null,\n    "disk": {\n      "enough": true,\n      "needs_free_bytes": 1713188512,\n      "…": "…"\n    }\n  },\n  "…": "…"\n}',
    zh: {
      cmdTitle: "PowerShell · 先 dry-run 校验预算，再断点续传下载",
      cmdNote: "--dry-run 不创建任何目录或文件；若磁盘空间不足或超过 PLINTH_MAX_NEW_BYTES 预算则直接以退出码 2 拒绝",
      outTitle: "download --dry-run --json 输出节选 (stdout)",
      outNote: "exit 0 允许写入 · exit 2 磁盘或预算守卫拒绝"
    },
    en: {
      cmdTitle: "PowerShell · Dry-run budget check, then verified download",
      cmdNote: "--dry-run writes nothing to disk. If free space or PLINTH_MAX_NEW_BYTES is exceeded, it refuses cleanly with exit code 2.",
      outTitle: "download --dry-run --json excerpt (stdout)",
      outNote: "exit 0 allowed · exit 2 refused by disk or budget guard"
    }
  },
  run: {
    exitCode: "NDJSON stream",
    cmd: 'plinth run Qwen3-0.6B-Q8_0.gguf --json\n\ncurl http://127.0.0.1:17870/v1/chat/completions \\\n  -H "Content-Type: application/json" \\\n  -d \'{"model":"Qwen3-0.6B-Q8_0",\n       "messages":[{"role":"user","content":"Hi"}]}\'',
    out: '{\n  "schema": 1,\n  "event": "ready",\n  "url": "http://127.0.0.1:17870",\n  "api_base": "http://127.0.0.1:17870/v1",\n  "messages_url": "http://127.0.0.1:17870/v1/messages",\n  "model": "Qwen3-0.6B-Q8_0",\n  "engine": "llama_cpp",\n  "port": 17870,\n  "native_messages": true,\n  "remote": null,\n  "…": "…"\n}',
    zh: {
      cmdTitle: "PowerShell · 启动统一网关并按 OpenAI 接口调用",
      cmdNote: "就绪后会输出一行 event: ready 的 JSON，携带 api_base、messages_url、model 与 pid，直接供下游 Agent 接入",
      outTitle: "run --json 就绪事件节选 (stdout NDJSON)",
      outNote: "同时兼容 OpenAI /v1/chat/completions 与 Anthropic /v1/messages"
    },
    en: {
      cmdTitle: "PowerShell · Launch gateway and query OpenAI API",
      cmdNote: "Emits a ready JSON line with api_base, messages_url, model, and pid once the local gateway answers.",
      outTitle: "run --json ready event excerpt (stdout NDJSON)",
      outNote: "Supports OpenAI /v1/chat/completions and Anthropic /v1/messages"
    }
  },
  bench: {
    exitCode: "exit 0",
    cmd: "plinth bench run --json\nplinth metrics live --count 3 --json",
    out: '{\n  "schema": 1,\n  "id": 1,\n  "status": "completed",\n  "error": null,\n  "engine": "llama_cpp",\n  "alias": "Qwen3-0.6B-Q8_0",\n  "preset": "balanced",\n  "summary": {\n    "prefill_tps": 18509.2,\n    "decode_tps": 526.4,\n    "ttft_ms": 29.0\n  },\n  "cases": [{\n    "target_prompt_tokens": 512,\n    "generated_tokens": 128,\n    "…": "…"\n  }],\n  "…": "…"\n}',
    zh: {
      cmdTitle: "PowerShell · 对运行中的网关执行测速与实时指标采样",
      cmdNote: "bench run 约一分钟内测完预填充、解码速度与首字延迟；metrics live 按行输出实时硬件与推理采样",
      outTitle: "bench run --json 结果节选 (stdout)",
      outNote: "结果自动归档至模型库，支持 plinth bench results --json 检索"
    },
    en: {
      cmdTitle: "PowerShell · Benchmark live gateway and stream metrics",
      cmdNote: "bench run measures prefill, decode speed, and TTFT against the active model; metrics live streams JSON samples per line.",
      outTitle: "bench run --json excerpt (stdout)",
      outNote: "Archived in library · retrieve with plinth bench results --json"
    }
  },
  status: {
    exitCode: "exit 0 / 3",
    cmd: "plinth status --json\nplinth stop --model-only --json",
    out: '// running (exit 0)\n{\n  "schema": 1,\n  "running": true,\n  "url": "http://127.0.0.1:17870",\n  "gateway": "ok",\n  "listen": "127.0.0.1:17870",\n  "model": {\n    "state": "ready",\n    "alias": "Qwen3-0.6B-Q8_0",\n    "engine": "llama_cpp",\n    "…": "…"\n  },\n  "remote": { "enabled": false, "…": "…" },\n  "…": "…"\n}\n\n// stopped (exit 3)\n{\n  "schema": 1,\n  "running": false,\n  "url": "http://127.0.0.1:17870",\n  "reason": "…"\n}',
    zh: {
      cmdTitle: "PowerShell · 查询运行状态或仅卸载模型保留网关",
      cmdNote: "应用打开时 CLI 可直接看到桌面端托管的网关状态，--model-only 只卸载模型且绝不会强行关闭桌面应用",
      outTitle: "status --json 输出节选 (stdout)",
      outNote: "管理操作自动携带 Windows 凭据管理器中的本机管理令牌"
    },
    en: {
      cmdTitle: "PowerShell · Inspect gateway status or unload model",
      cmdNote: "Sees the desktop app's running gateway automatically. --model-only unloads the model without closing the desktop app.",
      outTitle: "status --json excerpt (stdout)",
      outNote: "State-changing calls authenticate via Windows Credential Manager token"
    }
  }
};

const state = {
  lang: document.documentElement.getAttribute("data-lang") === "en" ? "en" : "zh",
  theme: document.documentElement.getAttribute("data-theme") === "dark" ? "dark" : "light",
  gallery: "studio",
  engine: "llama",
  cli: "probe"
};

let toastTimer = null;

/* Motion tokens are read from CSS, so the site has one motion scale (same values as the app). */
function motionMs(name) {
  const raw = getComputedStyle(document.documentElement).getPropertyValue(name);
  const v = parseFloat(raw);
  return Number.isFinite(v) ? v : 0;
}

function motionEase(name) {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim();
}

const reducedMotion = () => !!(window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches);

/* A panel whose content was swapped lands instead of blinking; a rapid second swap moves on from where it is. */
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
    // gravity takes it away: it leaves downward, faster than it landed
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

  const copyShaTitle = document.getElementById("copy-sha-btn");
  if (copyShaTitle) copyShaTitle.setAttribute("title", t("hero.ctaCopyHash"));

  document.querySelectorAll("[data-i18n]").forEach((el) => {
    const key = el.getAttribute("data-i18n");
    if (key) el.textContent = t(key);
  });

  document.querySelectorAll("[data-set-lang]").forEach((btn) => {
    const isActive = btn.getAttribute("data-set-lang") === state.lang;
    btn.setAttribute("aria-pressed", String(isActive));
  });

  renderGallery(false);
  renderEngine();
  renderCli();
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

function renderEngine() {
  const item = ENGINE_DATA[state.engine] || ENGINE_DATA.llama;
  const copy = item[state.lang] || item.zh;
  const panel = document.getElementById("engine-detail-panel");
  const changed = state.engine !== renderEngine.shown;
  renderEngine.shown = state.engine;

  document.querySelectorAll("[data-engine]").forEach((btn) => {
    const selected = btn.getAttribute("data-engine") === state.engine;
    btn.setAttribute("aria-selected", String(selected));
    btn.setAttribute("tabindex", selected ? "0" : "-1");
    if (selected && panel) panel.setAttribute("aria-labelledby", btn.id);
  });

  const nameEl = document.getElementById("eng-detail-name");
  const badgeEl = document.getElementById("eng-detail-badge");
  const descEl = document.getElementById("eng-detail-desc");
  const formatEl = document.getElementById("eng-spec-format");
  const scopeEl = document.getElementById("eng-spec-scope");
  const updateEl = document.getElementById("eng-spec-update");
  const statusEl = document.getElementById("eng-spec-status");

  if (nameEl) nameEl.textContent = item.name;
  if (badgeEl) {
    badgeEl.className = "pill-badge " + item.badgeClass;
    badgeEl.textContent = copy.badge;
  }
  if (descEl) descEl.textContent = copy.desc;
  if (formatEl) formatEl.textContent = copy.format;
  if (scopeEl) scopeEl.textContent = copy.scope;
  if (updateEl) updateEl.textContent = copy.update;
  if (statusEl) statusEl.textContent = copy.status;
  if (changed) panelIn(panel);
}

function renderCli() {
  const item = CLI_DATA[state.cli] || CLI_DATA.probe;
  const copy = item[state.lang] || item.zh;
  const panel = document.getElementById("cli-panel");
  const changed = state.cli !== renderCli.shown;
  renderCli.shown = state.cli;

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
  if (outCode) outCode.textContent = item.out;
  if (outNote) outNote.textContent = copy.outNote;
  if (exitBadge) exitBadge.textContent = item.exitCode;
  if (changed) panelIn(panel);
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
  // Language switcher
  document.querySelectorAll("[data-set-lang]").forEach((btn) => {
    btn.addEventListener("click", () => {
      setLang(btn.getAttribute("data-set-lang"));
    });
  });

  // Theme switcher
  const themeBtn = document.getElementById("theme-toggle");
  if (themeBtn) {
    themeBtn.addEventListener("click", () => {
      setTheme(state.theme === "dark" ? "light" : "dark");
    });
  }

  // Unified API Copy button
  const copyApiBtn = document.getElementById("copy-api-btn");
  if (copyApiBtn) {
    copyApiBtn.addEventListener("click", () => {
      copyText("http://127.0.0.1:17870/v1", copyApiBtn, "common.copy", "toast.apiCopied");
    });
  }

  // Release download: the installer link and the full checksum behind the short one
  const downloadBtn = document.getElementById("hero-download-btn");
  if (downloadBtn) downloadBtn.setAttribute("href", INSTALLER.url);

  // Linux downloads: the hero links and the Linux install block share the one LINUX record above.
  const linuxDeb = document.getElementById("hero-linux-deb");
  if (linuxDeb) linuxDeb.setAttribute("href", LINUX.deb.url);
  const linuxAppImage = document.getElementById("hero-linux-appimage");
  if (linuxAppImage) linuxAppImage.setAttribute("href", LINUX.appimage.url);
  const linuxBlockDeb = document.getElementById("linux-block-deb");
  if (linuxBlockDeb) linuxBlockDeb.setAttribute("href", LINUX.deb.url);
  const linuxBlockAppImage = document.getElementById("linux-block-appimage");
  if (linuxBlockAppImage) linuxBlockAppImage.setAttribute("href", LINUX.appimage.url);

  const copyShaBtn = document.getElementById("copy-sha-btn");
  if (copyShaBtn) {
    copyShaBtn.addEventListener("click", () => {
      copyText(INSTALLER.sha256, copyShaBtn, "hero.ctaCopyHash", "toast.hashCopied");
    });
  }

  // Gallery tabs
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

  // Engine tabs
  document.querySelectorAll("[data-engine]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.engine = btn.getAttribute("data-engine");
      renderEngine();
    });
  });
  wireTabKeyboard("engine-tabs", "[data-engine]", (btn) => {
    state.engine = btn.getAttribute("data-engine");
    renderEngine();
  });

  // CLI tabs
  document.querySelectorAll("[data-cli]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.cli = btn.getAttribute("data-cli");
      renderCli();
    });
  });
  wireTabKeyboard("cli-tabs", "[data-cli]", (btn) => {
    state.cli = btn.getAttribute("data-cli");
    renderCli();
  });

  // CLI copy button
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
