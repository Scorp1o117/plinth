# Plinth 桌面版 UI 稿（单一风格）

一个静态 HTML 桌面应用稿，把原型 `local-inference-manager` 的全部功能按 `DESIGN.md`（Basalt Period）重做。离线可开：双击 `index.html`（`file://`），无 CDN、无网络字体、无构建依赖。

| 文件 | 作用 |
|---|---|
| `../../DESIGN.md` | 风格规范，原样保存自 stringers.io，未改动 |
| <https://stringers.io/styles/cards/basalt-period.md> | 风格参考页（参考图不随本仓库分发） |
| `../tokens/tokens.json` | 令牌源文件（唯一真值） |
| `../tokens/tokens.css` | 由 `tools/build-tokens.mjs` 从 json 生成的 CSS 自定义属性 |
| `../icons/`、`../../ICONS.md` | 54 个手绘图标、流水线、规则（draw-icons） |
| `index.src.html` → `index.html` | 页面源与生成物（`tools/sync.mjs` 展开图标并内联 sprite） |
| `app.css`、`app.js` | 样式（只用令牌）与模拟状态 |
| `screenshots/` | 全部画面截图 |

重新生成：`node design/icons/build-icons.mjs && node design/mockups/tools/build-tokens.mjs && node design/mockups/tools/sync.mjs`。

URL 参数仅用于截图：`?still`（停掉自动进度）、`?theme=dark`、`?state=stopped|gguf|rebuilding`。

## 命名冲突

风格名里的 “basalt” 不出现在任何界面文字里。界面里的 Basalt 只指推理引擎，卡片写作 **“Basalt 引擎 · 实验”**，带 `EXPERIMENTAL` 角标。CSS 里风格里的深色大卡叫 `.slab`，不叫 basalt。令牌名保留 DESIGN.md 的 `--color-slab-*`。

## 从手机到桌面：适配取舍

| DESIGN.md（手机） | 桌面稿 | 原因 |
|---|---|---|
| 底部 tab 栏 | **左侧导航栏**，96 px 宽，5 项。当前项 = 实心图标 + 墨色粗体标签 + 1.5 px 圆角描边框（沿用“今天”格子的做法） | 桌面纵向空间更贵，左栏不占高度；一屏能同时看到全部 5 个入口 |
| 单列卡片 | 两/三列卡片网格，内容最宽 1180 px；1024 宽时降为两列或单列 | 专家要看密度，不要滚很多屏 |
| 400 pt 高的深色大卡 | 保留，放在“工作台”左侧，高度 400 px，圆角 34。它是页面唯一的深色块，跟随当前选中的引擎，是启动/停止状态机的主体 | 守住“一页只有一个深色物体” |
| 白色胶囊按钮 | 保留，且在大卡里只出现一次主按钮；其余按钮是黑色胶囊 / 描边胶囊 / 灰胶囊三种 | 与 DESIGN.md 一致 |
| 70 pt 圆角行 + 46 pt 彩色圆缩略图 | 引擎列表直接用；缩略图里是引擎图标，右侧是药丸角标 + 状态 | |
| 拱形彩色角标 | **全圆药丸角标，填色按含义**（见下方偏离 5）。角标文字是大写英文标签（READY / RUNNING / STALE / EXPERIMENTAL），或简短中文 | 颜色只用在这些小角标上，引擎缩略图仍按引擎着色 |
| 环形图卡 | 显存、内存两张环形卡，只用灰阶三档 | |
| 小写英文大标题 + 句号 | **中文大标题，不带句号**，如“工作台”“准备”（见下方偏离 6）。英文 eyebrow 仍是大写字距；英文小写标题（workspace.、models.）和字标 plinth. 保留句号 | 界面是中文，小写英文标题放不进去 |
| 无阴影 | 同样无阴影；只有大卡有 DESIGN.md 里的轻投影 | |
| SF Pro / New York | **Resource Han Rounded CN**（圆体，OFL 1.1，见偏离 7），字体栈为 Resource Han Rounded → Segoe UI Variable → Segoe UI → Microsoft YaHei UI → system-ui。代码仍用 SF Mono → Cascadia Mono → Consolas。字体文件随应用打包，没有任何网络字体 | |
| 浅/深色 | 都做了。设置里“跟随系统 / 浅色 / 深色”，顶栏图标循环切换 | |

对 DESIGN.md 的偏离（都记在令牌的 `$extensions` 里或这里）：

1. **次要文字色**浅色模式从 `#7C7F81` 加深到 `#66696B`。原值在 `#EEEFEF` 上只有 3.2:1，过不了 4.5:1。
2. **角标上的标签字**用墨色，不用 DESIGN.md 的 `*-tag` 淡色（淡紫字压在紫底上约 1.4:1）。`*-tag` 令牌保留。
3. **深色模式主按钮**是浅底深字（`--color-action` / `--color-on-action`）。DESIGN.md 没规定深色里的黑色胶囊。
4. 桌面扩展令牌：导航栏宽、内容最大宽、控件高 44 / 36、代码字号 13、描边宽、焦点环、图标尺寸、动效。
5. **药丸角标，颜色表示含义**（负责人的决定，偏离 DESIGN.md 的半圆拱形角标）。`.badge` 四角全圆（`--radius-full`），高度和字体不变，文字居中；所有角标都有填色，不再有透明描边角标（原 `.badge.neutral` 删除）：

   | 含义 | 类名 | 填色 |
   |---|---|---|
   | 就绪 / 正常 / 已验证 / 可用 / 已安装 | `sage` | `--color-badge-sage` |
   | 信息 / 版本 / 大小 / 剩余空间 / 数量 | `mist` | `--color-badge-mist` |
   | 警告 / 过期 / 需要处理 / 只问这一次 | `sand` | `--color-badge-sand` |
   | 测试版 / 实验 / 新 | `lavender` | `--color-badge-lavender` |
   | 运行中 / 活动 | `ink` | `--color-action` 底、`--color-on-action` 字（浅色是墨底白字，深色自动反相，否则深色里看不见） |
   | 错误 / 失败 | `rose` | 新令牌 `--color-badge-rose`（#E8C4C4，同一家族的柔和粉色；`-tag` 淡色同样新增） |

   粉彩底上的字仍是 `--color-badge-ink`（#161718）。对比度：薰衣草 7.5:1，沙 13.0:1，鼠尾草 11.1:1，雾蓝 12.2:1，玫瑰 11.2:1，墨底白字 18.0:1，都不低于 4.5:1。粉彩令牌浅色和深色共用，所以两种主题结果相同。品牌横幅（`design/brand/tools/build-brand.mjs`）里的拱形角标也改成了同样的药丸。
6. **中文标题和界面文字不带句号「。」**（负责人的决定，偏离 DESIGN.md“标题以句号结尾”）。页面标题、卡片标题、分区标题、引导步骤标题、大卡标题、提示、按钮、角标、标签、状态行和错误文字都不以「。」结尾；多句的段落句与句之间保留「。」，只去掉最后一个。英文不变：eyebrow、英文小写标题（workspace.、models.）、字标 plinth.。`node tools/check-stops.mjs` 扫描 `app.js`、`index.src.html`、桌面端 `ui/` 和 Rust 里显示在界面上的字符串，发现以「。」结尾的就失败。
7. **界面字体换成 Resource Han Rounded CN**（负责人的决定，偏离 DESIGN.md 的 SF Pro）。思源黑体的圆体衍生字体，SIL OFL 1.1。保留字名只有 Adobe 的 “Source”，字族名沿用上游的 “Resource Han Rounded”，没有改名（理由见 `fonts/FONTS.md`）。只带 400 / 500 / 700 三个字重，`600` 由 500（Medium）承担；每个字重子集化成 woff2，约 630 KB（完整字体 13 MB，不进仓库）。字体放在 `design/mockups/fonts` 和 `crates/plinth-desktop/ui/fonts`，`fonts.css` 里 `@font-face` 加 `font-display: swap`。不在子集里的字（模型卡片、对话里的生僻字）按 `tokens.json` 的字体栈回退到 Segoe UI Variable / Segoe UI / Microsoft YaHei UI。等宽字体不变。

## 画面（5 个）

| 画面 | 内容 | 截图（1280x800 / 1024x700） |
|---|---|---|
| **工作台** `#/studio` | 深色大卡（引擎状态机）+ 引擎列表 + 统一 API 胶囊；显存环、内存环、去重节省；模型信息；需要注意（四级提示） | `studio-1280x800.png`、`studio-1024x700.png` |
| **准备** `#/prepare` | 四阶段条、安装方案表单、Basalt 实验构建面板、高级选项、方案预览与资产清单、任务卡 | `prepare-*` |
| **参数** `#/tuning` | 缓存过期面板、引擎页签、运行配置、常用参数（带推荐）、高级参数、启动预览、显存估算、运行控制 | `tuning-*`（默认拍的是缓存过期的 GGUF 派生 pack） |
| **资产** `#/assets` | 文件清单与状态、诊断、已准备缓存、能力、去重节省、磁盘、下载缺失文件对话框 | `assets-*` |
| **日志** `#/logs` | 运行日志、访问记录、下载任务、出错恢复步骤、运行根目录、外观与版本 | `logs-*` |

另有整页长图 `*-1280x800-full.png`、深色 `studio-1280x800-dark.png` / `tuning-1280x800-dark.png`、状态图 `studio-stopped`、`tuning-locked-running`、`tuning-rebuilding`、`studio-test-api`、`assets-dialog`、`prepare-basalt-detect`，以及 `studio-1280x800-reduced-motion.png`。

## 原型功能盘点：每项在新稿里的位置

来源：`local-inference-manager/public/`（`index.html`、`app.js`、`workspace.js`、`onboarding.js`）和 `desktop/`（`main.js`、`preload.cjs`）。只读，未改动。

### 外壳与桌面桥

| 原型功能 | 新位置 |
|---|---|
| 品牌与“桌面版 / 开发工作区” | 导航栏顶部徽标与底部“桌面版 v0.3.0” |
| 实时状态行 + 状态点（连接 / 运行实例 / 下载任务数 / 错误） | 顶栏左侧描边状态胶囊，随状态机更新 |
| 版本号 | 导航栏底部、日志页“设置”卡 |
| 主题 system → light → dark（含原生 setTheme） | 顶栏图标循环；日志页“外观”三选一，两处同步 |
| 刷新 | 顶栏刷新图标；准备页“刷新任务”；日志页“刷新” |
| 打开数据目录（desktop） | 顶栏按钮；资产页、日志页还有模型 / 日志目录；运行根目录逐项“打开”（data / logs / components / models / derived / runs） |
| 左侧锚点（模型 / 引擎 / 准备 / 任务 / 配置） | 5 个画面的左侧导航 |
| 回环地址说明 127.0.0.1 | 工作台 API 胶囊、日志页底部说明 |
| 页脚提示（文本模式、MTP/Vision 未启用、Basalt 固定实验构建 v0.6.2 · PR #1258 head 5772b8e8、不改 PATH） | 日志页设置卡说明；资产页“能力”卡；准备页 Basalt 面板；准备页高级选项；参数页“命令只做预览，不会改 PATH” |
| 跳到主要内容 | `.skip` 链接 |
| 服务中断对话框 / 事件 | `#dlg-down`，日志页“演示：服务中断提示”触发 |
| 单实例驻留 | 工作台“单实例驻留”标签；启动另一个引擎时先停掉当前实例并提示 |
| 离开页面的未保存警告、放弃未保存确认 | `beforeunload`；“重新加载磁盘配置”在有改动时弹 `#dlg-discard` |
| 桌面桥 IPC：appInfo、pickDirectory、pickFile、showItem、openFolder、copy、setTheme、onServiceDown | 版本显示；各路径旁的“选择”按钮；“打开”按钮；复制按钮；主题；服务中断对话框 |

### 模型头部与引擎

| 原型功能 | 新位置 |
|---|---|
| 模型名 Qwen4-35B-A3B、“SC117 · abliterated”、标签（本机 / 单实例驻留 / 仅文本） | 工作台页头 |
| 模型位置、存储（大小 + 文件数 / 计划）、当前运行（引擎·状态·PID）、本机硬件 | 工作台“模型。”卡 |
| 主操作（启动 / 准备并启动 / 停止实例 / 处理中…） | 大卡主按钮，随状态变化；被阻止时给出原因 |
| 测试 API；复制回环 API 地址 | 大卡“测试 API”；API 胶囊“复制回环地址” |
| 提示文案变体（运行端口 / 缺 N 个文件 / 校验失败 / 默认） | 大卡标题随状态变化；“需要注意”卡 |
| 5 个引擎配置（Strata 原生 pack / q4-lite、Strata GGUF 派生 pack、PolyStrata 双分片直读、Basalt .basalt 转换包、llama.cpp GGUF）含档位、端口、状态 | 工作台引擎列表（5 行）；参数页引擎页签（5 个） |
| 状态（stopped / running / starting / validating / stopping / error） | 状态点（实心 = 运行，空心 = 停止，半实心呼吸 = 过渡，方块 = 出错）+ 文字；validating 体现为“校验文件与兼容”下方的转圈提示行 |

### 准备（安装与任务）

| 原型功能 | 新位置 |
|---|---|
| 阶段条（检查 / 下载·复用 / 转换 / 启动） | 准备页顶部四段条；已完成（对勾）、进行中（深色 + 呼吸点，`aria-current=step`）、失败（描边 + 感叹号）、未开始（描边 + 序号） |
| 硬件行 | 安装卡标题右侧 |
| 引擎路线、构建（推荐 / 不可用原因）、档位、下载来源（自动 国内镜像优先 / 镜像 / 官方）、模型获取（已有 / 下载）、已有模型 | 安装卡表单；来源与获取是分段选择，不可用的构建带原因 |
| Basalt 面板：实验构建目录、选择、检测、状态行、检查项 ✓/✗ 与恢复提示 | 准备页 Basalt 面板，仅在路线为 Basalt 时出现 |
| 高级：应用安装目录、已有模型目录（选择）、复用组件、完成后运行、网络说明 | “高级安装选项”折叠区 |
| 方案：构建标签与推荐、四项指标（预计下载 / 转换缓存 / 空间预算 / 目标盘可用）、提示、资产列表（下载 / 复用，含 url 与 sha256） | “方案预览。”卡 |
| 预览准备方案 / 一键安装并运行；状态行 | 安装卡底部按钮与状态行；用官方来源会演示失败 |
| 任务：引擎·状态、步骤（Basalt 6 步，其他 5 步）、阶段、进度字节与百分比、文件 / url、错误、已登记配置与 /v1/models 链接、操作（取消并保留缓存与断点 / 按当前来源继续·重试 / 测试短文本 API / 停止 / 启动）、事件、刷新 | 准备页任务卡 4 张（下载中、Basalt 转换中、失败、已完成）；暂停 / 继续 / 切换镜像 |

### 参数

| 原型功能 | 新位置 |
|---|---|
| 运行信息行（状态·版本·PID·端口·错误）、出错提示 | “运行配置。”卡右上；出错时卡内提示 |
| 表单：模型目录（选择）、引擎 exe（选择）、档位、PLE Q4（16–32GB）/ Q8_0（64+GB）、端口、上下文 512–32768、GPU 层数 0–99（仅 llama）、Python 运行时、Strata server.py（选择）、覆盖映射 JSON + 提示 | “运行配置。”卡；字段按引擎显示或隐藏；JSON 非法会抖动并标红 |
| 参数状态（探测中 / 已保存 / 未保存 / 运行中先停止） | 页头状态胶囊 + 运行中时的锁定横幅 |
| 硬件行（GPU 名 / MiB / 空闲、内存、CPU 线程） | “常用参数。”卡 |
| 应用本机推荐 / 恢复引擎默认 / 重新加载磁盘配置、推荐理由 | “常用参数。”卡头部三个按钮；推荐依据一行 |
| 参数来源 / CLI help | 折叠区 |
| 常用参数（标签·单位、枚举 / 布尔 / 数字 / 路径、flag、默认、说明、证据、阻止原因、未验收选项） | 每个参数一块：推荐芯片可一键应用；被阻止与未验收的选项写明原因 |
| 高级参数（搜索、选择、添加、移除、候选说明） | “高级参数。”卡 |
| 启动预览（命令 + argv JSON + 差异说明）、复制 | “启动预览。”卡，PowerShell 反引号续行 |
| 准备（GGUF 项目缓存 / PolyStrata tokenizer 缓存 / 转换并校验 Basalt pack）、保存配置、校验文件与兼容、启动、停止、重启 | “运行控制。”卡；运行中字段锁定 |
| 显存估算 | “显存估算。”卡：权重 8.62 + KV + 预留，对 16 GB，安全 / 紧张 / 超出 |

### 资产与日志

| 原型功能 | 新位置 |
|---|---|
| 诊断（校验通过 / 错误列表） | 资产页顶部状态与“诊断。”卡 |
| 已准备缓存（就绪 / 未就绪、目录、缓存标识） | 资产页“已准备缓存。”卡 + 复制 |
| 文件行（verified / missing / size-mismatch / hash-mismatch / no-published-hash、角色、大小、名称、路径、SHA-256 或“未公布；只检查尺寸”、来源链接） | 资产页“模型文件。”卡，5 种状态各有图标与文字 |
| 能力 MTP / Vision | “能力。”卡 |
| 下载缺失文件 → 确认（N 个文件、字节、剩余空间、目标、不覆盖原件、取消保留断点） | `#dlg-missing` |
| 统一 API URL + 复制 + 发送测试请求（回复、tokens、耗时） | 工作台 API 胶囊、“测试 API”结果块 |
| 下载任务列表（id·状态·当前·已接收·错误·取消下载） | 日志页“下载任务。”卡 |
| 运行日志 / 实际路径（刷新、runDir、spec JSON、日志） | 日志页“运行日志。”卡 |
| 访问记录 access.jsonl 最近 8 条 | 日志页“访问记录。”表 |
| 运行根目录（程序资源只读 / 运行时组件 / 用户数据） | 日志页“运行根目录。”卡 |

没有丢掉的功能；原型里没有的、新增的只有两个：去重节省与缓存过期。

## 新增的两个 PRD 概念

**资产去重节省（CAS）**：显示在三处。工作台大卡下的一行 “复用 Shard 2，节省 11.52 GB”；工作台“去重节省。”卡（11.52 GB、占用 10.51 / 逻辑 22.03 的比例条）；资产页“去重节省。”卡（SHA-256 一致、硬链接复用的说明和占用 / 节省的分段条）。准备页的资产清单里，复用项标“复用”，下载项标“下载”。

**缓存过期警告**：缓存指纹 = hash(源文件 SHA-256, 引擎, 引擎版本, 准备参数)。Strata · GGUF 派生 pack 的 Shard 1 变了（`3f9c…a1d2 → b7e4…09c8`）。出现在：工作台“需要注意”卡（缓存过期）、引擎列表（STALE 角标 + “缓存过期”）、参数页顶部的**墨色描边面板**（受影响文件 `trunk40.gguf`、`packs/qwen4-35b-a3b-ud-q4_k_xl/`，约 14 分钟，重建前无法启动，主按钮“重建缓存”）、资产页缓存卡与 Shard 1 行。点“重建缓存”会进入进度、完成后变成“缓存与源权重一致”。直接点“启动”会被拦下，大卡与面板抖动一下并跳到面板。四级提示（正常 / 性能提示 / 硬件不兼容 / 缓存过期）都在“需要注意”卡里：选 PolyStrata 会出现“硬件不兼容”。

## 令牌

所有颜色、圆角、字号、时长、缓动都来自 `tokens.css`。`node tools/check-tokens.mjs` 会扫描 `app.css`、`index.src.html`、`app.js`，发现写死的颜色 / 字号 / 圆角 / 时长 / 缓动就失败（当前通过）。间距与尺寸大多用令牌，少量布局宽度（输入框宽、日志最大高）直接写数值。

动效令牌：`--motion-fast` 120 ms、`--motion-select` 150 ms、`--motion-base` 200 ms、`--motion-slow` 350 ms、`--motion-draw` 500 ms、`--motion-shake` 360 ms、`--motion-pulse` 700 ms；缓动 `--motion-ease-standard`、`--motion-ease-spring`；`--motion-press-opacity` 0.7、`--motion-press-scale` 0.97、`--motion-hover-opacity` 0.88、`--motion-select-scale` 0.96；位移 `--motion-shift-sm/md`、`--motion-shake-shift`。

## 图标

图标规格、规则和流水线见根目录 `ICONS.md`。用法：导航 5 个（选中态为实心）、引擎 4 个（引擎行缩略图、页签、卡片）、操作 20 个（按钮里与文字并排；仅图标的按钮带 `aria-label`）、硬件 / 数据 11 个、状态 5 个、界面 9 个。对照图在 `design/icons/sheets/`。文字意思不清的按钮保留文字，如“切换镜像”“按当前来源继续”。

## 动效反馈

每个可点击 / 可编辑控件都有反馈。减弱动效时（`prefers-reduced-motion: reduce`）令牌把位移、缩放归零，只保留透明度与颜色变化，反馈不会消失。

| 交互 | 反馈 | 令牌 |
|---|---|---|
| 悬停（按钮、行、页签、导航、图标按钮） | 底色叠一层 hover 色；主按钮降到 0.88 不透明 | `--motion-fast`、`--color-hover`、`--motion-hover-opacity` |
| 按下 | 不透明度 0.7，缩到 0.97 | `--motion-fast`、`--motion-press-opacity`、`--motion-press-scale` |
| 键盘焦点 | 2 px 墨色环，从稍远处收拢；大卡上用白环 | `--motion-select`、`--layout-focus-w`、`--layout-focus-offset`、`--motion-shift-sm` |
| 导航切换（页面切换） | 新页面淡入并上移，图标变实心并弹一下 | `--motion-base`、`--motion-shift-md`、`--motion-select`、`--motion-ease-spring`、`--motion-select-scale` |
| 页签 / 分段选择 | 选中底色渐变，选中项弹一下 | `--motion-select`、`--motion-ease-spring` |
| 开关 | 滑块弹性移动，轨道变色 | `--motion-base`、`--motion-ease-spring`、`--motion-select` |
| 复选框 | 对勾缩放出现 | `--motion-select` |
| 复制 | 按钮变“已复制”，对勾描线绘出，吐司弹出，1.6 秒后复位 | `--motion-draw`、`--motion-base`、`--motion-ease-spring` |
| 启动 / 停止 | 状态点呼吸；大卡标题淡入换字；主按钮变灰并转圈；成功后状态胶囊闪一下 | `--motion-pulse`、`--motion-base`、`--motion-draw`、`--motion-ease-standard` |
| 进度更新 | 进度条用 `scaleX` 过渡，不改宽度 | `--motion-slow`、`--motion-ease-standard` |
| 环形图更新 | 环段的 dasharray 过渡 | `--motion-slow` |
| 出错（被阻止的启动、非法 JSON、不可用构建、失败任务） | 控件抖一下，底色闪一下，吐司给原因；减弱动效时只闪色 | `--motion-shake`、`--motion-shake-shift`、`--motion-pulse` |
| 成功（检测通过、保存、校验、测试 API） | 对勾描线；按钮短暂变“已完成” | `--motion-draw`、`--motion-base` |
| 卡片展开 / 收起（折叠区） | 高度用 grid 行 0fr→1fr 过渡，箭头翻转；收起时延迟隐藏 | `--motion-base`、`--motion-ease-standard` |
| 对话框 | 淡入、轻微放大并上移 | `--motion-base`、`--motion-scale-in`、`--motion-shift-md` |
| 吐司 | 弹性出现，2.6 秒后淡出 | `--motion-base`、`--motion-ease-spring` |
| 主题切换 | 背景与文字颜色渐变 | `--motion-base` |
| 刷新 / 加载中图标 | 旋转；减弱动效时改为呼吸 | `--motion-draw`、`--motion-pulse` |
| 状态胶囊与徽标变化（已保存 / 未保存、安全 / 紧张） | 底色闪一下 | `--motion-pulse` |
| 准备页阶段条换步 | 新的当前步弹入，圆点呼吸；完成的步画出对勾；失败的步抖动。减弱动效时只淡入与变色 | `--motion-base`、`--motion-ease-spring`、`--motion-pulse`、`--motion-shake` |
| 工作台徽标（slab 上的 P）换状态 | P 弹一下，底座在运行时变亮、启动/停止时呼吸，出错时抖动。减弱动效时只淡入与变色 | `--motion-base`、`--motion-pulse`、`--motion-shake` |

## 验证

在 Edge（Chromium）里实测，全部通过：

- `node tools/shoot.mjs --extra`：5 画面 x 1280x800 / 1024x700，无横向溢出、无控制台错误、无元素溢出右边界；另有长图、深色、状态图。
- `node tools/states.mjs`：51 条断言（启动 / 停止状态机、单实例切换、Basalt 转换中被拦、PolyStrata 硬件不兼容、缓存过期拦截并跳转、重建完成后可启动、运行中锁定、复制反馈、主题循环、折叠、对话框 Esc、推荐 / 保存 / 未保存、非法 JSON、估算警告、高级参数增删、引擎字段显隐、官方来源失败再换镜像成功、暂停 / 继续 / 切换镜像、减弱动效令牌）。
- `dd.mjs audit`（5 画面 x 浅 / 深 x 两个视口）：对比度 0 项失败、焦点环全部可见、无遮挡、无小目标、无控制台错误；`dd.mjs lint` 与 `aesthetic` 通过。
- `tools/focus-walk.mjs`：键盘 Tab 走遍每个画面，无元素在视口外或被盖住。
- `tools/check-tokens.mjs`：无写死的颜色 / 字号 / 圆角 / 时长 / 缓动。
- `tools/check-stops.mjs`：中文界面字符串不以「。」结尾（偏离 6）。

没有验证的：真实 Windows 字体渲染以外的浏览器（只用了 Edge）；屏幕阅读器朗读；触屏；比 1024 更窄的窗口；`prefers-reduced-motion` 只做了令牌与计算样式断言和一张截图，没有逐个动画目测；Tauri 外壳里的真实文件选择、剪贴板和系统托盘。进度、下载、转换、重建都是定时器模拟，没有接任何引擎或网络。

## 品牌标

导航栏左上角用 `design/brand/icons/plinth-mark-small-slab.svg` 的几何（32 网格），渐变、夜间细边和灰色底座取自 tokens（`--color-slab-*`、`--color-slab-edge`、`--color-on-slab-faint`）；工作台 slab 里的徽标是 `plinth-app-slab.svg` 去掉圆角底板后的白色 P + 灰色底座（`--color-on-slab`、`--color-emblem-grey`）。标签页图标指向 `../brand/icons/favicon.svg`。页面标题由脚本聚焦（供读屏器朗读），不画焦点环；控件的焦点环保留。
