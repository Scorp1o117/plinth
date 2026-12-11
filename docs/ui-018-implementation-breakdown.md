# Plinth 0.1.8 UI 页面映射与实现拆解

- 状态：**待 GPT酱评审的实施拆解（主人已委托 GPT酱审核批准）**
- 基准代码：`origin/main` `7726641`（`Studio: use on the running model opens it instead of reloading (#163) (#171)`）
- 配套原型：`design/prototypes/ui-018/index.html`；可直接打开的单文件版本：`design/prototypes/ui-018/plinth-ui-018-prototype.html`
- 范围：本阶段只交付映射与拆解，**不改生产 UI / Rust**。下文中的“目标”都是实施时的约束，不表示当前 main 已经实现。

---

## 1. 输入与审计基线

### 1.1 已接受的方向

- item 275 的对象优先原型已被主人接受：侧边一级对象为 **工作台 / 模型 / 引擎 / 对话 / 监控 / 设置**，`帮助` 固定在底部。
- `准备` 不再占固定一级导航；它是“选择模型后的部署确认 + 当前部署任务”的上下文页面，仍可通过 `#/prepare`、任务入口和流程按钮直达。
- GPT《Plinth UI/UX 重构任务规范》作为约束输入采用，但其中“Runtime 合并”不采用：主人明确要求 **引擎独立成一级**。
- 教程/每页引导（item 270）先只保留右上角入口和锚点位置；本拆解不要求同时实现教程内容。
- 入库原型已按主人后续反馈补上示例：监控保留线条图表 + 数字；对话页把详细统计放在每条模型回答底部；设置页增加“关于与项目”；导航/页面切换保留 Basalt Period 动效方向。

### 1.2 GitHub #219：启动参数可发现性原型输入

- #219 要求评审三个设计问题：每个模型是否有一个可外部编辑的 JSON 参数文件、能否像 LM Studio 那样逐项图形化编辑启动参数、模型服务器/模型库是否能提供更清楚的左侧对象组织。
- 0.1.8 原型当前采用的**信息架构候选**是：`模型` 页内把 `模型服务器` 限定为正在运行的实例，把 `模型库` 限定为磁盘上的已下载/导入文件对象；停止或尚未启动的模型留在库里，不复制成第二个服务器对象。`发现模型` 仍是独立 tab，不混入本地库。
- 参数入口不只藏在一个按钮里：模型库行、运行中服务器卡、右侧详情、工作台当前模型状态和部署确认的 `自定义运行配置` 都进入同一个共享参数编辑器原型。
- 原型验证的深链形状是 `#/models/params/<model-id>`；`#/prepare/config` 继续作为部署确认里的同一编辑器入口，`#/tuning` / `#/workspace/tuning` 仍兼容到这里。这个模型级地址仍是候选，不是未评审前的生产路由承诺。
- 结构化编辑是主模型，但参数目录的最终事实源应是引擎能力 manifest / PEC 提供的分组、单位、类型、范围、支持标记和重启语义；Plinth 只拥有通用/共有项的呈现与校验。PEC 尚未落地前，原型 catalog 只是评审示例，不是生产参数清单或后端承诺。
- per-model JSON 的概念位置是 Plinth 配置目录下的 `params/<model-id>.launch.json`，不是模型库内部文件，因为模型库可能只读或来自外部位置。文件带 `schemaVersion`；打开、重新载入、重置都以磁盘 JSON 为事实源，外部编辑冲突必须显式解决。原型中的路径和动作仍是设计评审数据，不表示后端已经实现文件监听、diff 或写入。
- `额外引擎参数` 只作为 catalog/schema 未覆盖时的高级 fallback，也用于承接旧配置。raw flags 与结构化控件冲突时没有自动优先级：保存保持阻止，直到用户明确选择移除 raw flag、采用结构化值，或明确选择谁生效。
- 运行中模型的参数修改明确是“下次启动/重启后生效”，不能暗示热更新；保存、另存为 profile、还原修改和 dirty/conflict 状态都必须可见。
- 圆圈问号 hint 只用于语义不清、影响资源估算，或影响重启/支持语义的项目；不为每个普通控件都撒一个。悬停约 1 秒后展开，键盘聚焦也能阅读；页面只保留短标签、单位和一行以内的关键后果。reduced-motion 下不允许依赖位移动画表达含义。
- 版本切分的推荐口径是：0.1.8 只承载 #219 的信息架构和入口方向；完整 schema/catalog 编辑器、JSON 写入路径、外部编辑监听和迁移更可能属于 0.2.0，且要等 owner 批准原型后再排。这是一个待评审建议，不是已经拍板的版本切分。
- 上述内容属于设计/原型方向；**不扩大 P0-B 的集成部署范围，也不是生产 schema、文件格式、PEC 合同或路由的批准**。

### 1.3 GitHub #235：模型下载管理原型输入

- #235 的核心问题不是“显示一个百分比”，而是大模型下载开始以后，用户可以离开、回来、理解发生过什么，并能安全暂停、续传、重试或清理。
- 0.1.8 原型当前采用的**设计候选**是：全局顶栏保留一个持久的 `下载` 入口，带活跃任务计数和聚合小进度条；它不是 rail 一级对象，也不是只在下载期间出现的 transient percentage pill。原型深链是 `#/downloads`。
- 该页面是**模型下载管理器**，不是已经承诺的统一任务中心。v1 只覆盖模型文件，以及随模型一起下载的分片、mmproj/视觉投影、tokenizer 等组件；独立引擎安装、应用更新、全局队列和优先级排序明确是 later / out of scope。
- 下载页固定分为 `进行中` 与 `最近记录`：`进行中`覆盖下载中、已暂停、100% 后仍校验/导入中的任务；`最近记录`保留失败、取消、启动失败和已完成记录，让用户离开后仍能重建上下文。
- 行是对象卡片而不是后台 admin table：每行显示模型、量化/文件、当前阶段、已下载/总量；下载中显示速度和 ETA；失败行显示失败原因。行尾动作区明确标注“本行操作”，pause / resume / cancel / retry / open model / details 只作用于该行。
- 重复点击同一模型文件的下载不会创建第二条任务；原型行为是说明“任务已经存在”，跳转或滚动到对应行并短暂高亮。
- 100% 只表示字节传输完成，不等于可启动；校验或导入未完成时必须继续显示 `校验中` / `导入中`。经 `准备并启动` 发起的任务如果下载和校验已完成但启动失败，行状态必须明确写成启动阶段失败，不得伪装成下载失败。
- 取消不是删除：取消保留 partial 文件和可匹配 checkpoint；重试/继续优先从匹配的 checkpoint 续传。`清除历史` 只移除结束记录，`删除磁盘文件` 才释放对应行文件，两者必须有独立动作和不同确认文案。运行中模型使用的文件不得出现看似可直接删除的破坏性动作。
- reload/restart 的可理解恢复是设计验收的一部分：活动任务能重新找到，结束记录仍保留，匹配 partial checkpoint 可续传/重试；暂时无法恢复的文件事实不得伪装成可恢复任务。
- 上述内容仍属于设计/原型方向，不是生产路由、任务 registry、下载后端或文件删除行为的批准。

### 1.4 最新 main 上已有的关键事实

- 前端是无构建步骤的原生 ES modules：`crates/plinth-desktop/ui/js/main.js` 负责 shell/router，`js/routes.js` 负责 `#/<view>/<tab>`，`js/screens/*.js` 是页面面板。
- 当前生产视图是 `workspace / models / prepare / chat / tuning / assets / monitor / logs / settings / feedback / help`；**没有独立的 engines 视图**。
- 当前 rail 是 `workspace, models, prepare, chat, monitor` + 底部 `settings, help`。
- 当前已有一次路由合并及兼容重定向：`#/tuning`、`#/assets`、`#/logs`、`#/feedback`。
- `crates/plinth-desktop/tools/check-routes.mjs` 目前明确断言这 7 个 rail entry 和这些重定向；目标 IA 落地时必须同步改写，不能把现有断言误当目标行为。
- `S.run.steps` 现在固定为 `check / download / convert / launch`。引擎安装实际已经在普通 prepare 流程中发生，但被折叠在 `download` 步骤里；引擎更新、MTP、导入、库迁移不是统一的 run 模型。
- `task_active` 当前只恢复 prepare/download run；`prepare.rs` 的注释明确说，这个 build 从未跟踪的 engine、MTP 任务会缺席。`.part.json` 残留只作为文件事实展示，不能伪装成可恢复任务。
- `start_instance_approved` 通过 engine host 启动；host 内部有 health/warm-up/native API probe，但这些细粒度阶段没有作为独立 UI 阶段事件暴露。
- 当前 chat 事件只把 `tok_s / vram_mb / tokens / elapsed_ms` 写入 `S.chat.stats`；但是 `run_chat` 已经在请求中要求 `stream_options.include_usage`，网关层也已有 usage/timings 归一化逻辑，说明详细统计是合同扩展，不是凭空造数据。

### 1.5 开放/近期 PR 记账

实施时必须先 rebase 到当时最新 main，再处理下列并存工作：

| PR/分支 | 当前状态 | 对本拆解的影响 |
|---|---:|---|
| #164 `0.1.8 P0-A: signed update metadata and multi-source app updates` | open，checks green | 设置映射必须包含签名清单、更新来源列表、安装包镜像、过期/降级/签名失败文案；不能弱化签名与镜像信任规则。 |
| #167 `Web UI: the complete managed /admin` | open，checks green | 远程/Web UI 映射必须以完整 `/admin` 为准：session auth、dashboard、模型操作、设置编辑、引擎更新动作。桌面 UI 不重复造一个矛盾的管理面。 |
| #166 compact Studio engine card | 已合并进 main | 其“一行摘要 + 详情折叠”可复用为引擎页行组件的过渡形态，但所有权仍迁到独立 `引擎` 页。 |
| #170 + #171 model families / explicit switch / same-model guard | 已合并进 main | 模型页必须保留模型族、文件角色、显式切换、运行中切换和同模型 guard。 |
| #169 model-switch-mtp | closed unmerged | 不作为实施基线；相关意图已由 main 上的 #170/#171 口径覆盖。 |
| #162 update notes markdown、#161 latest.json tauri compat | 已合并进 main | 属于设置/更新基线；不重做。 |

---

## 2. 主人确认的 P0 硬约束

这些不是可选项，也不是“后续优化”。

### 2.1 一次集成部署是核心竞争力

选择模型后，不得要求用户分别进入引擎页、模型页、准备页、参数页才能完成配置。目标主路径是：

1. 检查硬件与可用空间；
2. 安装必要的推理引擎；
3. 下载模型及配套组件；
4. 执行必要的格式转换；
5. 启动引擎并验证 API；
6. 进入聊天界面。

这些阶段可以展示进度，但普通步骤不得逐个要求确认。只有以下情况才可以打断用户单独确认：

- 额外费用或明显大量下载/写入；
- 大量存储占用、存储位置变化；
- 删除文件、覆盖冲突；
- 安全设置变化，例如开放局域网、关闭 key、远程管理、防火墙；
- 会停止当前运行模型、取消当前任务或替换用户显式选择的动作。

### 2.2 参数设置采用渐进式披露

- 不做“新手版/专业版”两套 UI。
- 默认只暴露少量、清楚、足以启动的基线项。
- 高级参数折叠展示，且最多两层内可达。
- 正式 UI 应尽量使用图形化或“图形 + 文字”解释：显存/内存 meter、设备拓扑、上下文滑尺、组件构成条、命令行分段预览、状态时间线。不得用整页纯文字说明代替理解。
- 高级控制仍然存在：launch profiles、设备选择、extra args、命令行预览、每引擎专有参数都不能丢。

### 2.3 监控页保留线条图表 + 数字

主人明确否决“只保留数字卡片”的方向。目标监控页必须保留：

- 大号当前数值；
- 小型趋势线/sparkline；
- 主趋势图采用线条趋势，而不是改成纯条形或纯数字；
- 请求速度、上下文、显存/内存、GPU 利用率、温度、功耗等图表与数字同时存在。

### 2.4 每条模型回答底部必须有真实详细统计

目标形式（跟随每一条模型/assistant 回答，而不是只显示最新一轮）：

`首字延迟 493.344 ms｜累计 394 token｜输入速度 31.98 token/s｜输出速度 31.98 token/s｜生成 292 token`

归属与真实性要求：

- 统计挂在产生该回答的请求/消息上；用户滚回历史消息时，仍能看见那条回答当时的统计。
- 流式期间可以在当前正在生成的回答底部显示 live/实测中状态；请求结束时定稿并随该消息保留。
- 新一轮请求只初始化自己的统计，不得清空或覆盖历史回答的统计，也不得沿用上一轮数字冒充当前请求。
- token 数优先采用引擎/gateway 报出的 usage/timings；估算值必须标“估算”；不知道就显示“未知”。
- “累计”按示例解释为**该次请求总 token（输入 + 输出）**，不是聊天历史累计；若评审另有口径，需要在实现前确认。
- 生成 token 包含引擎报告的 completion tokens；对 thinking 模型，若引擎把 thinking 计入 completion，tooltip/说明必须说清，不得假装能拆分。
- TTFT 优先用引擎时间；没有引擎时间时可用桌面测到的首个 thinking/content token 时间，并标为“实测”。完全缺失则未知。
- 功能上线前的旧消息没有这些字段时，显示未知或不显示统计；不得回填假数据。

### 2.5 项目说明、链接与 Star 归入设置

- 设置新增/保留一个明确的 **关于与项目** 分组：Plinth 是做什么的、版本、发布者、许可证、第三方 notices、官网、仓库、release notes、GitHub sign-in 与 Star。
- 帮助继续负责教程、术语、FAQ、故障排查和反馈；问题反馈表、日志/诊断附件说明可以留在帮助/反馈。
- 项目宣传式说明、官网/仓库/release notes、Star 与 GitHub sign-in 的主归属不再放在帮助/反馈，避免用户为了了解项目或支持项目必须去帮助页找。
- 现有 feedback repo、HF discussion repo、GitHub OAuth client id 高级配置仍在设置中，并与 Star/sign-in 的用途在同一组或明确互链。

### 2.6 保留或改进既有动效

- 重构不得把现有 Basalt Period 动效做没：rail selection glide、view slide、列表 FLIP、segmented control pill、卡片/消息进入、dialog 进出、数字 tween、badge/value swap、progress/ring/meter transition 都必须保留或变得更好。
- 新页面、新导航和新组件必须接入同一套 motion tokens 与 `js/motion.js` 方向；不得另造一套时长、曲线或浮夸装饰动效。
- 动效用于表达空间连续性和状态变化：导航从哪里来、列表怎么重排、任务/数值怎么变化。不得为了“生动”增加分散注意力的循环动画。
- `prefers-reduced-motion` 下必须按现有 token/逻辑降级为短 opacity 或即时状态变化；焦点管理、Esc、键盘操作不能因为动效而退化。

---

## 3. 目标信息架构

### 3.1 一级导航

固定 rail：

1. `工作台` — 当前运行状态、下一步、注意力事项；
2. `模型` — 我的模型、发现模型、导入本地模型；
3. `引擎` — 引擎安装、选择、验证、更新、回滚、扫描；
4. `对话` — 内置试聊与逐条请求统计；
5. `监控` — 资源/API/性能/日志事实；
6. `设置` — 底部固定，包含应用设置与“关于与项目”；
7. `帮助` — 底部固定，承担教程/术语/排查/反馈，不再承担项目说明与 Star 的主归属。

`准备` 不在 rail，但仍是可深链页面：`#/prepare`。#235 原型选择把原 transient download percentage pill 演进为全局顶栏的持久 `下载` 入口：`#/downloads`。它不是 rail 一级对象，因为下载是作用在模型文件上的任务面，不是与模型/引擎并列的对象域；入口必须在不在 `准备` 页时也可点击。

### 3.2 页面责任一览

| 目标页面 | 核心责任 | 默认主行动 | 现有来源 |
|---|---|---|---|
| 工作台 | “现在是什么状态、下一步做什么”；单个清晰主行动；API 地址摘要；硬件/注意力摘要 | 启动/停止/选择模型/进入聊天（按状态唯一） | `workspace.js`、部分 `hub.js` |
| 模型 | 模型对象管理：发现、详情、文件/变体、组件、导入、已下载、切换 | 使用/部署/停止并切换 | `models.js`、`assets.js`、model file picker |
| 引擎 | 引擎对象管理：安装、选择、验证、版本、更新、回滚、扫描目录、测试结果 | 安装/选择/更新/重试（按行状态唯一） | `workspace.js` 引擎卡、`engupd.js`、scan/found 逻辑 |
| 准备（上下文页） | 一次部署确认 + 当前部署任务进度；不是独立工序入口 | `下载并启动` | `prepare.js`、部分 `models.js` detail、`tuning.js` |
| 下载（#235 原型候选） | 模型文件/随附组件下载的进行中队列、最近记录、恢复与按行操作；v1 不是全局任务中心 | 暂停/继续/取消/重试/打开模型（按行状态唯一） | `downloadbadge.js`、prepare download progress、`.part.json` 文件事实 |
| 对话 | 试聊、附件、思考流、停止、清空、每条模型回答底部的真实请求统计 | 发送/停止 | `chat.js`、attachments、chat backend |
| 监控 | 线条图 + 数字的资源趋势；API 状态与接入；性能测试；请求/日志 | 查看/导出/跑 benchmark | `monitor.js`、`logs.js`、`hub.js` benchmark、settings snippets |
| 设置 | 折叠分组管理应用级设置、安全确认、项目说明/链接/Star | 保存/启用/禁用按组 | `settings.js`、update/remote/storage/diagnostics、about/feedback metadata |
| 帮助 | 可搜索帮助、术语、FAQ/故障排查、反馈、教程重播入口 | 搜索/重播/反馈 | `help.js`、`feedback.js`、future item 270 |

---

## 4. Hash 路由与迁移矩阵

### 4.1 目标路由原则

- 所有旧书签和 deep link 必须落在有意义的新位置；redirect 使用 `history.replaceState`，避免 Back 回弹。
- 可见 tab label 按目标中文信息架构命名；内部 tab id 尽量沿用现有 id，减少迁移成本。
- `准备` 有两个内部状态，但不表现为平级 tab strip：
  - `#/prepare` / `#/prepare/confirm`：部署确认；
  - `#/prepare/config`：同一页中的自定义运行配置展开状态。
- 未知 view 仍回 workspace；未知 tab 仍回该 view 的第一个 tab。
- `#/models/params/<model-id>` 是 #219 原型正在验证的模型级参数编辑器候选深链；它必须在评审后才会变成生产合同。
- `#/downloads` 是 #235 原型正在验证的模型下载管理候选深链；它同样必须在评审后才会变成生产合同。

### 4.2 迁移表

| 当前/旧地址 | 目标地址 | 说明 |
|---|---|---|
| `#/workspace` | `#/workspace` | 保留；不再显示 `overview` tab strip。 |
| `#/workspace/overview` | `#/workspace` | canonical 化到无 tab 工作台。 |
| `#/workspace/tuning` | `#/prepare/config` | 参数不再是工作台平级 tab；作为部署确认内的配置状态。 |
| `#/tuning` | `#/prepare/config` | 旧兼容入口继续有效。 |
| `#/models` | `#/models/downloaded` | **有意行为变化**：对象优先默认“我的模型”。新用户空库时显示明确空态与“发现模型/导入”主行动。 |
| `#/models/find` | `#/models/find` | 保留，用于发现模型 deep link。 |
| `#/models/downloaded` | `#/models/downloaded` | 保留。 |
| `#/assets` | `#/models/downloaded` | 现有迁移继续有效。 |
| `#/prepare` | `#/prepare` | 保留，但不再从 rail 固定曝光。 |
| `#/prepare/confirm` | `#/prepare` | canonical 化到部署确认。 |
| `#/prepare/config` | `#/prepare/config` | 新增配置展开状态；不是独立专业页。原型把它作为共享参数编辑器的部署上下文入口。 |
| — | `#/models/params/<model-id>` | #219 原型候选：模型级共享参数编辑器深链；仍需 owner/DeepSeek/GPT 评审后才可转成生产路由。 |
| — | `#/downloads` | #235 原型候选：持久顶栏 `下载` 入口落到模型下载管理页；仍需评审后才可转成生产路由。 |
| `#/chat` | `#/chat` | 保留。 |
| `#/engines` | `#/engines` | 新增一级页面。 |
| `#/monitor` | `#/monitor/live`（可见名为“概览”） | 内部 id 继续用 `live` 以降低迁移成本。 |
| `#/monitor/live` | `#/monitor/live` | 保留；label 改为概览。 |
| `#/monitor/api` | `#/monitor/api` | 新增 API/客户端接入规范位置。 |
| `#/monitor/bench` | `#/monitor/bench` | 新增性能测试规范位置。 |
| `#/monitor/hist` | `#/monitor/logs` | 请求历史、过滤、表格和 CSV 归入“日志与请求”；benchmark 记录归入 `#/monitor/bench`。 |
| `#/monitor/logs` | `#/monitor/logs` | 保留。 |
| `#/logs` | `#/monitor/logs` | 现有迁移继续有效。 |
| `#/settings` | `#/settings` | 保留；页内分折叠组。 |
| `#/help` / `#/help/help` | `#/help` | 保留。 |
| `#/help/feedback` | `#/help/feedback` | 保留。 |
| `#/feedback` | `#/help/feedback` | 现有迁移继续有效。 |

### 4.3 实现受影响的测试与链接

- `crates/plinth-desktop/tools/check-routes.mjs`：重写 rail 顺序、默认 tab、redirect 和 stale text 断言。
- `js/routes.js`：新增 `engines`；调整 `models`、`monitor` tabs；支持 prepare 的 hidden substate。
- `js/rail.js`：移除 prepare，新增 engines，保持 settings/help 底部。
- 全局 action 映射：`open_params`/`GO_PARAMS` 类入口不得再落到 `workspace/tuning`；`choose-location` 仍落 prepare；`choose-file` 应按上下文落 `models/downloaded` 或 `models/find`。
- 所有 `data-action="goto"`、`go('...')`、error block `next` action 都要全量审计。

---

## 5. 现有功能归属矩阵

“移动”表示所有权迁走；上下文摘要可以保留，但不得复制成第二套状态源。

### 5.0 当前 shell / 全局行为（`main.js`、`rail.js`、badge、dialog）

| 现有功能 | 目标归属 | 处理 |
|---|---|---|
| 顶部状态 pill：gateway、instance、prepare 状态、生成中 VRAM/tok/s、mock chip | 全局顶部 + 监控事实 | 保留紧凑状态；live 明细不多处复制，监控/概览是完整事实。mock chip 只在 mock/dev 出现。 |
| 主题循环按钮（system/light/dark）与页面重绘 | 全局顶部 + 设置/常规 | 保留快捷切换；设置中仍可选择。 |
| `refresh-all` 手动刷新硬件/实例/gateway/library/engines/settings | 全局顶部 | 保留；不得替代事件驱动更新。 |
| 应用更新 badge、更新 dialog、notes、install now/later/pending restart | 独立 update badge + 设置/更新 | 保留双入口同一状态源；任务中心不把应用更新伪装成普通任务。 |
| download badge | 持久顶栏 `下载` 入口 | #235 v1 原型演进为可见的 `下载` 入口与 `#/downloads`；它带计数/聚合状态，不再是只有下载中才出现的百分比 pill。统一任务中心只保留概念空间，不在 v1 承诺。 |
| glossary term dialog、help link、copy button、shared confirm/big dialog | 共享组件 + 帮助 | 保留；新页面继续复用，不另造术语/确认体系。 |
| dialog Escape/focus/close 行为 | 全局 shell | 保留并纳入可访问性验收。 |
| onboarding open/resume | 帮助 + 右上角教程入口 | item 270 对齐；当前兼容出口不能在重构中坏掉。 |
| 全局 `goto/open-logs/choose-location/choose-file/open-workspace` | 路由 action 映射 | 按 §4 改目标地址并全量测试。 |
| rail 动效、view slide、tab focus、document title | 全局 shell | 保留并纳入验收；新增 engines 后重测方向、焦点、标题和 reduced-motion，不得退化为无反馈跳转。 |

### 5.1 当前 `workspace.js` / Studio

| 现有功能 | 目标归属 | 处理 |
|---|---|---|
| 运行/启动中/停止中/错误/未选模型/未下载/就绪 hero 状态机 | 工作台 | 保留并降噪；一页只有一个主按钮。 |
| 模型加载进度条（真实 engine monitor progress；估算要标注） | 工作台摘要 + 监控/概览 | 保留真实/估算口径；不得用固定动画假装下载或加载进度。 |
| 启动、停止、选择模型、去准备、去聊天 | 工作台 | 保留为状态驱动的唯一主行动/次行动。 |
| 启动失败后的 fallback engine offer | 工作台注意力区 + 引擎页事实 | 保留“用户显式选择才切换”，不得自动换引擎。 |
| 统一 API 地址 pill | 工作台摘要 + 监控/API 详页 | 工作台保留一行复制；客户端示例和状态详情迁到监控/API。 |
| 当前运行 profile、engine/build/options/origin | 监控/概览 + 工作台折叠摘要 | 工作台只保留必要状态，完整事实在监控。 |
| VRAM/RAM ring、VRAM 组成条 | 工作台摘要 + 监控/概览 | 工作台保留简化硬件卡；趋势和精确数据在监控。多卡/effective set 不得求和造假。 |
| dedup 节省统计 | 工作台摘要 + 设置/存储 | 完整存储与清理解释在设置/存储。 |
| benchmark row | 监控/性能测试 | 工作台最多保留“查看性能”上下文链接，不维护第二套 benchmark 控制。 |
| 引擎卡片、推荐/支持/选择 | 引擎页 | 工作台不再承担引擎管理。 |
| 引擎安装 plan/packages/progress/cancel | 引擎页 + 任务中心 | 独立安装由引擎页发起；部署链中的安装由准备页任务阶段展示。 |
| 引擎目录扫描、添加/移除、found builds、use/test | 引擎页 | 全量迁移。 |
| 引擎更新检查、更新、回滚、smoke test、derived conversion 提示（`engupd.js`） | 引擎页 | 全量迁移；PR167 的 `/admin` 触发同一后端任务时也要在桌面任务中心可见。 |
| HF 更新 notices | 模型/我的模型 + 工作台注意力 | 按对象归模型；工作台只提醒需要处理。 |
| legacy import banner | 工作台一次性注意力 + 设置/存储背景 | 保留“只问一次”语义和 no-copy hardlink 说明。 |

### 5.2 当前 `models.js`（发现模型）

| 现有功能 | 目标归属 | 处理 |
|---|---|---|
| HF 搜索、推荐/trending/most-downloaded、VRAM tier 过滤、catalog refresh | 模型/发现模型 | 保留。 |
| 模型卡片、兼容 verdict、vision/multimodal badge、native pack offer | 模型/发现模型 + 共享模型详情组件 | 保留；native pack 不得偷偷替代用户选择的 GGUF。 |
| 模型详情 dialog：文件/variant、revision、probe、engine estimate、“how decided” | 共享模型详情 drawer/dialog | 发现和已下载共用，避免两套真相。 |
| vision/projector/mmproj 状态与获取缺失 projector | 模型详情 + 部署确认 | 保留；部署确认显示是否包含配套组件。 |
| per-model auto-load switch、vision projector auto/choose/off、settings error surface | 模型对象详情 | 保留；设置写入仍走 gateway `/models/settings` 合同，错误不能只消失在控制台。 |
| MTP 检测、更新提示、安全/原地升级、free-space requirement | 模型/我的模型详情 + 任务中心 | 保留确认；MTP 任务纳入任务中心。 |
| 本地文件夹导入：scan candidates、select all/none、hardlink 说明、冲突替换、导入后使用 | 模型页全局“导入本地模型”drawer/dialog | 不再是发现页侧栏的附属长表单；仍保留全部 scan/conflict 语义。 |
| “use this model” / file choice | 模型对象主行动 | 已下载则使用/切换；未下载则进入部署确认。 |

### 5.3 当前 `assets.js`（已下载）

| 现有功能 | 目标归属 | 处理 |
|---|---|---|
| 模型族行、family icons、同族文件聚合 | 模型/我的模型 | 保留并做成对象行。 |
| 文件角色：model/draft/PLE/vision，split-shard consolidation | 模型对象详情/文件表 | 折叠在行内，不把组件伪装成独立模型。 |
| per-model remembered file choice | 模型对象详情 | 保留；同模型 guard 不重复启动。 |
| use/switch file picker、运行中停止并切换 | 模型/我的模型 + 显式确认 | 保留 #170/#171 的显式切换语义；繁忙/同模型按 main 行为。 |
| 删除模型、source deletion、二次确认 | 模型/我的模型详情 | 保留危险确认；这是允许打断用户的删除类确认。 |
| HF update checks | 模型/我的模型详情/行内 badge | 保留；点击后进入更新详情或部署确认。 |

### 5.4 当前 `prepare.js`

| 现有功能 | 目标归属 | 处理 |
|---|---|---|
| plan cache/inflight key（repo/file/revision/engine/root/mock/library） | 部署确认页 | 保留；不得因页面重排重复 probe。 |
| download/reuse/write size、free space、存储位置/volume | 部署确认页核心摘要 | 图形化显示下载/复用/写入/剩余空间。 |
| engine choice、file list/components、source/fallback links | 部署确认页 | 引擎选择在此可被修改，但不需要跳去引擎页。 |
| multimodal/projector state、native-pack offer、warnings/problems | 部署确认页 | 保留为组件/兼容性区。 |
| big-action confirmation marker | 部署确认页 | 保留；这是允许确认的“大存储/大下载”场景。 |
| fixed steps `check/download/convert/launch` | 部署任务六阶段视觉映射 | 需要合同扩展，见 §7。 |
| pause/cancel/retry、partial leftovers、plan-read progress | 当前任务卡 + 任务中心 | 保留；partial 仍明确是文件残留，不是可恢复任务。 |
| copy download/HF links、open model folder、choose PLE、use native pack、fetch missing projector | 部署确认页高级/故障处理区 | 默认折叠，失败时展开。 |

### 5.5 当前 `tuning.js`

| 现有功能 | 目标归属 | 处理 |
|---|---|---|
| context ceiling/clamping、ctx 输入+滑尺 | 部署确认/运行配置 | 默认基线项之一，配图形化内存影响。 |
| GPU layers、CPU MoE、KV cache、Flash Attention、batch/threads/parallel | 高级运行配置 | 折叠；按引擎能力禁用/隐藏并说明。 |
| VRAM/RAM reserves、pool workers、prefill、conversation cache、projector-on-CPU | 高级运行配置 | 折叠；使用 meter/图形+短说明。 |
| drafting / MTP Auto/Off | 高级运行配置 + 模型文件事实 | 保留 #170/#171 语义。 |
| device selection / effective GPU | 高级运行配置 | 必须按 effective GPU set 真实显示；未知就未知。 |
| extra args、命令行预览/复制 | 高级运行配置最深层 | 保留透明性；不得伪装成 GUI 能覆盖所有能力。 |
| launch profiles CRUD/default/rename/launch | 运行配置 profile 区 | 保留；运行中锁定或“下次启动生效”的状态必须明确。 |
| reset recommended、save、start、copy command、dirty state | 运行配置 footer/命令预览 | 保留；save/start 的生效时机和 dirty 状态必须清楚。 |
| engine resource verdict、raw details、projector/draft/MTP extras、fit cache | 运行配置摘要/高级解释 | 保留引擎自己的 verdict 和 details toggle；前端本地估算不得覆盖引擎结论。 |
| 资源估计来自 engine resource/effective GPU answer | 运行配置摘要 | 不可退回自行求和；未知显式标未知。 |

### 5.6 当前 `chat.js`

| 现有功能 | 目标归属 | 处理 |
|---|---|---|
| streaming chat、thinking 分离、stop/clear/suggestions | 对话 | 保留。 |
| max tokens、thinking settings | 对话 composer 选项 | 保留，作为轻量本页设置。 |
| 图片/文本附件 picker/drop/paste、vision capability detection | 对话 | 保留；无视觉能力时明确说明。 |
| 当前简单 stats strip（tok/s、VRAM、tokens） | 当前正在生成回答的 live 状态 + 每条模型回答底部统计 | 不再作为唯一统计归宿；详细字段、真实性和历史归属规则见 §2.4 与 §8.7。 |
| 切换模型入口 | 对话顶部 | 指向 `models/downloaded`；运行中切换仍显式确认。 |

### 5.7 当前 `monitor.js` / `logs.js`

| 现有功能 | 目标归属 | 处理 |
|---|---|---|
| 15 分钟 live samples：VRAM/RAM/GPU util/temp/power | 监控/概览 | 保留线条图 + 大数字；多 GPU 不得只看第一张卡。 |
| model state、speed、TTFT、context used、engine process | 监控/概览 | 保留为实时事实卡。 |
| request history filters/charts/table/CSV export | 监控/日志与请求 | 迁入 logs tab 上半区。 |
| benchmark panel、benchmark records/comparison | 监控/性能测试 | 独立 tab，统一 ownership。 |
| activity logs filter/copy/refresh、API failure/demo switches | 监控/日志与请求 | 保留日志过滤/复制/刷新；demo backend failure switches 只在 mock/dev 出现。 |
| unified API status | 监控/API | 从日志/设置中收拢为规范位置。 |

### 5.8 当前 `settings.js`

| 现有功能 | 目标归属 | 处理 |
|---|---|---|
| Windows/Linux app update、release notes、mode、endpoint | 设置/更新 | 保留；PR164 合并后纳入 signed manifest、stale/downgrade/signature 状态。 |
| PR164 update sources、package mirror | 设置/更新 | 必须保留验证规则和“镜像不能改字节”的信任说明。 |
| startup/tray/CLI path | 设置/启动与系统 | 保留。 |
| source order、HF/ModelScope endpoints、GitHub mirrors、proxy、download concurrency、tokens | 设置/网络与来源 | 保留 token 显示/替换/清除确认。 |
| unified API port | 设置/远程与 Web UI 或网络与来源 | 建议放在“远程与 Web UI”，因为它影响本机/局域网地址。 |
| LAN remote、access key vs management key、防火墙、regenerate、connected clients、admin URL | 设置/远程与 Web UI | 保留所有安全确认；PR167 后解释 `/admin` 登录、session、管理密钥区别。 |
| library roots、root move、move progress/cancel、cache scan/clean、data dir | 设置/存储 | 保留完整 moveBlocked/写锁/外部文件/partial 逻辑。 |
| diagnostics export/reveal | 设置/高级与诊断 | 保留。 |
| API snippets/guides（`snippetCard`） | 监控/API | 迁出设置；设置只保留“查看接入方式”链接。 |
| autoload timeout/idle/switch-on-request/allow-remote | 设置/服务行为 | 保留；与远程安全说明关联。 |
| engine memory limits / conversion caps / ready timeout | 设置/高级与诊断 | 保留为全局安全/资源上限，不搬到每模型参数。 |
| theme/language/experimental | 设置/常规与高级 | 分组折叠；统计永远关闭的事实保留。 |
| feedback repos/HF discussion repo/GitHub OAuth client id | 设置/关于与项目（高级子区） | 保留现有校验；与 Star/sign-in 的用途在同一处说明，不拆散。 |
| about_info 版本/发布者/许可证/第三方 notices | 设置/关于与项目 | 从帮助迁入；帮助可链接，不复制第二套项目事实。 |
| engine update card（`engupd.js`） | 引擎页 | 迁出设置。 |

### 5.9 当前 `help.js` / `feedback.js`

| 现有功能 | 目标归属 | 处理 |
|---|---|---|
| searchable help、glossary、FAQ | 帮助 | 保留；右上角教程入口只作统一入口，不复制帮助内容。 |
| feedback issue prefill/report、optional logs、diagnostics attach提示 | 帮助/反馈 | 保留；这是问题反馈，不是项目宣传/说明。 |
| about/version/publisher/license/third-party notices、官网/仓库/release notes、GitHub sign-in/star | 设置/关于与项目 | 主归属迁入设置；帮助/反馈只保留通向反馈动作的上下文链接，不维护第二套 Star/项目信息卡。 |

---

## 6. 目标页面实施拆解

### 6.1 工作台

布局：

- 顶部状态 slab：当前模型/引擎/状态/唯一主行动。
- 下一行动卡：按状态只给一个主路径，例如“选择模型”“下载并启动”“进入聊天”“查看错误”。
- API 一行摘要：固定 `/v1` 地址、复制、跳监控/API。
- 硬件与当前运行摘要：少量数字 + 图形；详细趋势去监控。
- 需要处理事项：启动失败 fallback、网关未开、模型未下载、HF 更新、legacy import。

状态机必须覆盖：

`no_model → model_selected_not_downloaded → ready_to_start → starting → running → stopping/error`。错误状态不得锁死引擎选择（#159 已修，不可回归）。

### 6.2 模型

- `我的模型`是第一个 visible tab；`发现模型`是第二个。导入按钮在页面工具栏，打开 drawer/dialog。
- 模型对象行显示：模型名、family、当前文件/量化、大小、状态（已下载/运行中/可更新/缺组件）、一个主行动。
- 行内折叠详情显示：主权重、draft、PLE、vision/projector、分片合并、revision/source、MTP 状态。
- 文件选择器保留“同一模型多个权重文件”与“运行中切换”语义；同模型 use 不重启。
- 发现页卡片保留 VRAM tier、兼容 verdict、趋势/下载量/推荐排序；详情使用共享组件。

### 6.3 引擎

页面内容：

- 当前使用引擎 hero：版本、backend、验证状态、当前模型是否正在使用。
- 引擎对象行：llama.cpp / Strata / PolyStrata / Basalt。
- 行状态：未安装/已安装/可更新/更新中/回滚可用/验证通过/未验证/不支持。
- 行操作：安装、选择、更新、回滚、查看 notes、取消、查看 smoke test、打开/管理扫描目录、使用 found build。
- 文案必须沿用“不锁版本”：已验证只表示验证过，不表示只能用这个版本；未验证不得写成不可用。

### 6.4 准备 / 部署确认

页面左右或上下两区：

1. **部署确认**：模型/文件/revision、运行方式、引擎、设备/effective GPU、下载/复用/写入、存储位置、网络来源、配套组件、兼容警告、资源估计。
2. **当前任务**：六阶段进度、当前文件、速度、ETA、来源/回退、pause/resume/cancel/retry、失败下一步。

主按钮：`下载并启动`。次按钮：`仅下载`。高级入口：`自定义运行配置`（折叠，不是独立专业页）。

普通 GGUF/llama.cpp 无转换时必须显示“转换：跳过（不需要）”，不得假装执行了转换。native/qeng 路径有实际转换/写盘时才显示执行。

### 6.5 对话

- 保持现有轻量聊天，不变成监控页。
- 每条 assistant/model 回答底部都展示该次请求统计：TTFT、累计 token、输入速度、输出速度、生成 token；形式可以是一行紧凑 chips 或 bubble 底部 meta row。
- 流式期间，当前正在生成的回答底部可以显示“首字延迟已测/生成中”等 live 状态；请求结束后定稿并随这条消息保留。
- composer 附近可以保留极简 live 状态（例如当前生成中速度/VRAM），但它不能替代逐条消息统计，也不能让旧数字看似属于新请求。
- 新一轮请求只给自己的 assistant placeholder 初始化统计；历史消息统计不清空、不覆盖、不复用。
- 功能上线前的旧消息没有统计数据时按 unknown/无统计说明处理，不回填假数据。
- 保留附件、thinking、stop/clear、max tokens/thinking。

### 6.6 监控

目标 visible tabs：

1. `概览`（内部 id 可继续 `live`）：模型状态、速度、TTFT、上下文、VRAM/RAM/GPU 利用率/温度/功耗，全部线条图 + 数字。
2. `API`：统一 API 状态、local/LAN 地址、模型别名、客户端接入示例、Web UI 入口说明。
3. `性能测试`：benchmark 启动/进度、历史记录、同模型跨引擎对比。
4. `日志`：请求历史、过滤、图表、CSV、activity log、复制/刷新。

多 GPU 要求：series/model/sample 不得只读取 `gpus[0]` 后就声称全机；按 effective GPU set 或 per-card 展示，未知就未知。

### 6.7 设置

设置页改为一页折叠分组，而不是长平铺：

1. 更新；
2. 网络与来源；
3. 远程与 Web UI；
4. 存储；
5. 启动与系统；
6. 服务行为；
7. 常规与高级/诊断；
8. 关于与项目。

“关于与项目”至少承担：Plinth 项目简介、版本、发布者、许可证、第三方 notices、官网、仓库、release notes、GitHub sign-in 与 Star。feedback repo/HF discussion repo/GitHub OAuth client id 等高级配置可以放在该组高级子区，或从常规高级明确链接过去。

危险/安全确认保持现状或更强：远程开启、关闭 LAN key、远程管理、重新生成 key、防火墙、清理缓存、删除/迁移存储、覆盖冲突。

### 6.8 帮助

- 保留帮助/反馈两个 tab。
- 帮助主责是教程、术语、FAQ、故障排查和反馈；不再承担项目说明、官网/仓库/Star 的主归属。
- 反馈页继续保留预填 issue、日志/诊断附件说明和讨论入口；它可以链接到设置/关于与项目，但不复制第二套项目事实或 Star 卡。
- 教程与每页引导入口在全局右上角，不占主导航。
- item 270 实施时使用统一 `data-guide` 锚点；本 UI 重构只预留稳定锚点，不写教程文案。


---

## 7. 集成部署流与任务中心

### 7.1 六阶段的真实现状映射

| 目标阶段 | 当前后端事实 | 需要的合同/展示改动 |
|---|---|---|
| 1 检查硬件和可用空间 | `prepare::run` 的 `check` 已复查 free space、library root，并保存 active library | 直接映射；补充硬件/兼容摘要。 |
| 2 安装必要引擎 | 非 native 路径中 `engine::ensure_build` 已在 download 前执行，但事件仍叫 `download` | 增加稳定 `stage=engine` 或独立 step/substep 字段，不能靠前端的本地化文案猜测。 |
| 3 下载模型和组件 | 现有 `download` 聚合 bytes/rate/eta/file/endpoint/source/switched | 保留；source fallback 如实展示。bytes/百分比只描述传输，不代表校验、导入或启动完成。 |
| 4 校验并导入模型文件 | 目前常被折叠在 download 完成语义里，缺少独立 UI 事实 | 增加 `verify/import` 阶段或等价 substep；100% 传输后仍校验/导入时必须如实显示。 |
| 5 必要格式转换 | plain GGUF `convert=skipped`；native/qeng 路径有额外 publish/patch/conversion | 按实际路径显示 done/skipped/error；不得虚构。 |
| 6 启动引擎 | `launch` 调 `start_instance_approved` → host switch | 保留实例事件；失败显示 fallback offer。 |
| 7 验证 API 并进入聊天 | host 内部 warm-up/native API probe 真实存在，但未单独 emit | 增加 validation progress/result；`进入聊天`是 UI continuation，不伪装为后端验证。 |

阶段顺序必须由后端真实事件决定：plain GGUF 的转换可以是 skipped，native/qeng 路径的 conversion/publish 与校验/导入先后也可能不同；UI 只按实际 `stage`/`substep` 展示，不用固定 mock 顺序掩盖事实。

### 7.2 部署确认规则

- 初次点击 `下载并启动` 前，页面已经把引擎安装体量、模型下载、转换写入、存储位置、free space、组件和安全/运行影响合并说明。
- 一旦确认，普通阶段自动串联，不再逐步弹确认。
- 如果执行中发现与确认内容不一致（需要更多空间、额外大文件、删除/覆盖、停止运行模型、改变安全设置），必须停止在安全边界并重新说明；不得借“集成流程”绕过 `guard::check_run` 或现有安全 guard。
- `仅下载`仍是次要路径；完成状态是 ready，不得假装已启动。

### 7.3 任务中心目标模型与 #235 下载管理原型

远期统一任务中心可以收拢 prepare/deployment、engine install/update/rollback、MTP upgrade、model import、library move 等真实可恢复/可观察任务，应用更新也仍应保留独立 update badge，而不是伪装成普通任务。**但 #235 的 v1 原型刻意更窄**：它只把持久顶栏 `下载` 入口做成模型下载管理器，给未来任务中心保留概念空间，不在 v1 承诺全局队列、优先级或跨类型任务编排。

#235 v1 的对象范围：模型主权重文件，以及随同一模型下载的分片、mmproj/视觉投影、tokenizer 等组件。独立 engine install、应用更新、MTP 升级、library move、全局 queue/priority 都明确是 later/out of scope。

#### 原型行状态模型

| 行状态 | 真实含义 | 行内可用动作示例 |
|---|---|---|
| `downloading` | 仍在传输字节；百分比只表示传输进度 | 暂停、取消、详情 |
| `paused` | 用户暂停；已写入字节和 checkpoint 保留，速度/ETA 不应假装仍存在 | 继续、取消、详情 |
| `verifying/importing` | 传输可到 100%，但 SHA/组件完整性校验或导入尚未完成，不能说“已可启动” | 取消（如实现允许）、详情 |
| `download_failed` | 失败发生在下载/来源/校验等下载链路；原因必须展示 | 重试、删除磁盘文件、详情 |
| `cancelled` | 用户取消；partial 文件保留，是否能续传取决于 checkpoint 匹配 | 继续下载、删除磁盘文件、详情 |
| `startup_failed` | 下载与校验已完成，失败发生在启动/API validation 阶段；不得标成下载失败 | 重试启动、打开模型、详情 |
| `done` | 文件已导入模型库并可被对应模型使用 | 打开模型、详情；删除磁盘文件必须在使用状态 guard 后才可出现 |

行尾动作区必须在视觉上属于该行，不能像页面级 toolbar。完成行的 `打开模型` 应落到对应模型对象；运行中或仍被使用的文件不得给出看似可立刻删除的破坏性动作。

#### 取消、重试、重复与恢复语义

- 取消只停止任务，不静默删除 partial 文件或 checkpoint；删除磁盘文件是独立破坏性动作。
- 重试/继续必须优先匹配已有 checkpoint，且不重复下载已确认字节；checkpoint 不存在、hash/context 不匹配或文件被用户改动时要如实回退，而不是假装续传。
- 同一模型文件/变体重复触发下载时，不创建第二个并行任务；UI 应说明任务已存在，并跳转、滚动、高亮已有行。
- `清除历史` 只移除结束记录，不释放磁盘空间；`删除磁盘文件` 只作用于对应行文件和 checkpoint，不清除历史记录本身。两个确认文案必须分别写出对象和后果。
- reload/restart 后，仍活动的任务应能重新绑定并出现在 `进行中`；完成、失败、取消、启动失败记录留在 `最近记录`；可匹配 partial checkpoint 可以继续/重试。暂时无法恢复的文件事实不得写成可恢复任务。

#### 远期统一 summary shape（不是 #235 v1 承诺）

```json
{
  "task_id": "task-12",
  "kind": "model_download|prepare|engine|engine_update|mtp|import|library_move",
  "title": "Qwen4-35B-A3B",
  "state": "running|paused|error|cancelled|done",
  "stage": "check|engine|download|verify|import|convert|launch|validate",
  "transfer_pct": 0.62,
  "bytes_done": 0,
  "bytes_total": 0,
  "rate_bps": 0,
  "eta_s": 0,
  "can_pause": true,
  "can_resume": false,
  "can_cancel": true,
  "recoverable": true,
  "updated_ms": 0,
  "error": null
}
```

这里的 `transfer_pct`/bytes 只表示字节传输；`verify`、`import`、`launch`、`validate` 是独立阶段事实，不能把 100% 传输显示成已验证、已导入或已启动。

### 7.4 恢复与并发

- 现有 `resumeRun` / `bindTask` / `adoptTask` 必须保留；reload 后真实进度不能归零。
- #235 的模型下载 v1 恢复验收更具体：活动下载/校验/导入任务应重新出现在 `进行中`；失败、取消、完成、启动失败默认留在 `最近记录`；可匹配的 partial checkpoint 可以继续/重试；清除历史只移除结束记录，不得删除 partial/checkpoint 或影响活动任务恢复。
- `task_active` 需要扩展为统一任务快照，至少覆盖 engine/MTP 这类当前明确缺失的 kind；暂时无法恢复的任务必须标 `recoverable:false` 或不出现在“可继续操作”的列表里。
- `.part.json` leftovers 继续只读展示为文件事实；可从新下载复用，但不得写成“可恢复任务”。
- 建议仍保持**一个主部署任务**。用户选择另一个模型时，不得静默取消旧任务；若产品决定替换，需要明确确认“取消当前部署任务”。这是取消/进度损失场景，不违反“普通步骤不打扰”。

### 7.5 完成后进入聊天

- 若用户仍停留在部署确认/任务页，API validation 完成后自动进入 `#/chat`；这不是额外确认。
- 若用户在下载期间主动切到别的页面，不从当前页面强行拽走；任务中心显示完成态和单个 `进入聊天` continuation。
- 若 validation 失败，留在任务页错误状态，给出 retry/open logs/fallback engine，而不是进入聊天。

---

## 8. 关键状态流

### 8.1 选择模型 → 部署 → 聊天

1. 模型页点击 `使用/部署`：`setCurrent` 保存 `{repo,file,engine,revision}`，导航到 `#/prepare`。
2. `prepare` 以 plan key 读取缓存或发起 `prepare_plan`；plan 显示真实下载/复用/写入/组件/警告。
3. 用户点击 `下载并启动`：`prepare_run(plan_id, prepare_and_start, confirm)`；big action 只在需要时确认一次。
4. `task://progress` 驱动任务卡和任务中心；`instance://state` 驱动工作台/状态 pill。
5. validation done 且 instance running：进入 chat；chat capability 重新读取。
6. 失败：错误属于具体 stage；retry 从安全点继续，partial 可复用但不伪装成任务。

### 8.2 已下载模型 use/switch

- 停止状态：`use` 只切换 current selection；启动仍由工作台/部署确认明确触发。
- 运行状态且不同文件/模型：显式确认后 `instance_switch`；backend 在单一 switch gate 下 stop→start，忙碌时拒绝。
- 同一运行文件：`use` 打开/聚焦当前模型，不重启（#171）。
- 引擎选择被用户显式改动时记住选择；fallback offer 只有用户点击后才成为选择。

### 8.3 启动/停止/崩溃

- `instance_start` / `instance_switch` 前验证 engine/file compatibility、extra args、profile。
- `instance://state` 是唯一实例事实源；工作台 hero、监控模型卡、chat enablement 都从它派生。
- crash 不清空事实为“正常停止”；错误 message/run_dir/log tail 保留，fallback offer 只展示不自动执行。

### 8.4 引擎安装/更新/回滚

- 独立安装从引擎页发起，经 install plan + big confirm。
- 部署链中的引擎安装不需要再次确认，前提是其体量/风险已在部署确认中列出。
- 更新/回滚必须保留 generation confirm：运行中模型被停止前要明确说出会停止哪个模型。
- smoke test 结果按步骤显示；失败可 rollback，但 rollback 也需显式确认。

### 8.5 下载来源与网络失败

- source order/endpoints/proxy 来自设置；task progress 保留 `endpoint/source/switched`。
- 网络失败不得破坏本地已下载模型、聊天和监控；错误只影响对应 stage。
- PR164 后应用更新 mirror/signature 逻辑独立于模型下载来源，不混用信任口径。

### 8.6 库迁移与写锁

- library move 持有 move gate；下载/转换/安装/导入不得写入迁移中的库。
- move plan 的 blocked 原因（空间、写入中、partial、external files）在设置/存储中保留。
- 任务中心显示 library move 状态，但不提供绕过 backend gate 的取消以外的操作。

### 8.7 对话详细统计流

1. `chat_send` 发起请求时记录本地 start time；backend 返回 request id 后，把该 id 绑定到当前 assistant placeholder。现有 early-event buffer 语义保留。
2. SSE 中第一个 thinking/content chunk 记录 measured TTFT。
3. 最终 chunk 解析 `usage.prompt_tokens/completion_tokens/total_tokens` 与 `timings.prompt_per_second/predicted_per_second/prompt_ms/predicted_ms`。
4. `chat://delta` done payload 增加字段：`ttft_ms`、`ttft_source`、`prompt_tokens`、`completion_tokens`、`total_tokens`、`tokens_estimated`、`prefill_tps`、`decode_tps`、`speed_source`。
5. 前端按 request id 把最终统计写入对应 `message.stats`；不要把历史统计只放在单一 `S.chat.stats` 里。`S.chat.stats` 若保留，只能作为当前 live 兼容层或派生缓存。
6. `msgHtml` 在每条 assistant 消息底部渲染自己的 stats；流式期间渲染 live/未知状态，done 后定稿。旧消息无 stats 时显示 unknown/无统计说明，不估算回填。

### 8.8 远程与 `/admin`

- 桌面设置页负责开启/关闭 LAN、key 模式、防火墙、密钥查看/重生成和 `/admin` 入口。
- `/admin` 自己负责 session 登录、dashboard、模型操作和设置编辑（PR167）。
- 桌面 UI 不复制 `/admin` 的完整管理 dashboard；只在监控/API 给出状态与入口说明。
- access key 与 management key 的区别必须在 UI 文案中保持清楚。

---

## 9. 前后端合同缺口

| 缺口 | 当前事实 | 目标处理 |
|---|---|---|
| 统一任务模型 | `task_active` 只恢复 prepare；engine/MTP 明确缺失 | 扩展 task registry/snapshot，前端 `S.tasks` 归一化。 |
| 六阶段进度 | 后端真实顺序大部分存在，但 engine install/API validation 不独立可见 | 新增稳定 stage/substep 字段或事件；UI adapter 兼容旧四步。 |
| `S.run.steps` 固定四步 | UI 只能画 check/download/convert/launch | 改为由 plan/run 的 stage list 驱动；老事件映射到新视觉。 |
| chat detailed stats | 只传 completion count 派生的 tok/s | 扩展 `chat://delta` done payload；消息模型按 request id 存 `message.stats`，`S.chat.stats` 最多保留为 active live 兼容层。 |
| 多 GPU series | `pushSample` 当前只取 `gpus[0]` | series 改为 per-GPU，UI 按 effective set/卡片展示；未知不明示求和。 |
| 参数页所有权 | tuning 是 workspace tab | 抽成 `RunConfigPanel` 组件，嵌入 prepare/config；保留 profiles/preset 存储。 |
| onboarding 依赖 | onboarding 复用 prepare/chat/tuning exports | 重构时保持兼容 export 或同步改造；不能让现有首次教程坏掉。 |
| mock backend/tests | mock 面板和 route tests 以旧 IA 为假设 | mock 增加 engines/monitors tabs/stats 缺失场景；更新 node tests。 |
| i18n/glossary | 新页面/阶段/统计需要新词条 | zh-CN/en 同步；术语仍走 glossary/hint。 |

---

## 10. 可复用组件与样式资产

优先复用，不引入前端框架或远程 chart library：

- `design/tokens/tokens.css`、Basalt Period tokens、`design/mockups/app.css` 的卡片/按钮/表单/网格语言。
- `design/icons/sprite.svg` 与现有 icon 命名；新增 nav engines 只使用已审过的图标体系。
- `js/util.js`：`confirmDialog`、`confirmBig`、`infoDialog`、`errorBlock`、`tabBar`、`copyButton`、formatters。
- `js/motion.js`：`flip`、`slideView`、`glideRail`、`syncSegs`、`tweenText`、`closeDlg/cancelClose/clearDialogMotion`、`fadeIn/swapIn`；遵守 tokens 与 reduced-motion。新增页面必须接入这些既有运动语言，不得回退成无反馈跳变。
- `js/charts.js`：`sparkHtml/sparkUpdate/lineHtml/barsHtml`；监控继续使用 SVG line/sparkline。
- `js/engupd.js`：smoke test/derived/version/trust row 可拆成引擎页组件。
- `js/hub.js`：running/models/meta/bench/resource estimate/gateway management allow-list。
- `js/updatenotes.js`、`js/updatebadge.js`、`js/downloadbadge.js`：更新 badge/notes 与任务入口的映射逻辑。
- `js/modelidentity.js`、model file picker、attachments/glossary/compose input 处理。

---

## 11. 分阶段实施拆解

### P0-A — 审计与拆解（本文件）

产出：本文件 + 原型入库 + GPT酱评审批准。不改生产 UI/Rust。

### P0-B — Shell、路由与对象页骨架

内容：

- 新增 `engines` view/panel；rail 改对象优先。
- 路由迁移表落地；`check-routes.mjs` 重写。
- workspace/models/engines 初步重排，先搬 ownership，不追求完美视觉。
- 保持旧入口 redirect、Back 行为、焦点管理。

验收：所有现有功能仍能打开；无 stale page 文案；zh/en smoke。

### P0-C — 模型对象页与部署确认

内容：

- 我的模型/发现模型/导入 drawer。
- 共享模型详情、文件/组件表、显式切换。
- prepare 改为部署确认 + 当前任务。
- `下载并启动`主路径视觉化。

验收：从发现/已下载到部署确认不超过规定点击；旧模型文件/MTP/mmproj/native pack 行为不丢。

### P0-D — 集成任务链与任务中心

内容：

- task registry/`task_active` 扩展；
- 六阶段 stage 合同；
- topbar 任务中心；
- reload recovery、partials、pause/resume/cancel/retry；
- completion 后进入聊天规则。

验收：reload 不丢真实进度；engine install/API validation 可见且不造假；多源 fallback 显示真实 endpoint/source。

### P0-E — RunConfigPanel 与渐进式披露

内容：

- 从 `tuning.js` 抽共享运行配置组件；
- profiles、设备、extra args、命令行预览完整保留；
- 基础/高级分层与图形化说明；
- `#/workspace/tuning`/`#/tuning` 迁移；
- 评审 #219 原型候选：运行中服务器/模型库入口、per-model JSON 文件动作、未来由引擎能力 manifest / PEC 驱动的参数目录、raw args 冲突恢复、未知键保留和重启语义。推荐把 0.1.8 限制在信息架构和入口验证；完整 schema/catalog 编辑器与 JSON 写入路径更可能进入 0.2.0。是否成为 P0-E 实施范围或继续后置，需要 owner/DeepSeek/GPT 评审决定。

验收：高级配置最多两层；空值=Plinth default 的语义不变；effective GPU 未知就未知。

### P0-F — 监控/API/对话统计

内容：

- 监控 tabs 重排为概览/API/性能/日志；
- benchmark ownership 迁移；
- request history/log 合并；
- 多 GPU series；
- per-message chat detailed stats backend/frontend。

验收：线条图+数字保留；每条 assistant 回答底部保留自己 request 的统计；mock 无 usage 时显示 unknown/估算标记；新请求不覆盖历史消息统计。

### P0-G — 设置、远程、PR164/167 对齐

内容：

- 设置折叠分组；
- snippets/guides 迁监控/API；
- engine updates 迁引擎页；
- signed update sources/package mirror；
- `/admin` 入口、密钥区别与 session 管理说明；
- “关于与项目”分组：about/version/notices、官网/仓库/release notes、GitHub sign-in/Star。

验收：安全确认不减少；PR164/167 merge 后无重复/矛盾入口；项目说明/Star 只在设置中有主归属，帮助/反馈不复制第二套。

### P1 — 教程锚点、响应式与强化

内容：

- `data-guide` 锚点稳定化；
- item 270 教程/spotlight 对齐；
- 窄窗口、DPI、键盘、screen reader、reduced motion、既有动效回归；
- 真实硬件/真实网络验收与截图证据。

---

## 12. 风险与缓解

| 风险 | 影响 | 缓解 |
|---|---|---|
| 大改 shell/routes 造成旧链接回归 | 用户书签、error action、教程失效 | 第一阶段只改路由+测试，迁移矩阵逐项自动化断言。 |
| 任务中心夸大恢复能力 | 用户以为 partial/engine task 可恢复 | 合同显式 `recoverable`；未知就只读/未知。 |
| 集成部署被误解为绕过确认 | 安全/存储风险 | big/destructive/security confirmation 保留；backend guard 不弱化。 |
| 参数渐进披露丢失专业控制 | 老用户能力退化 | RunConfigPanel 全量映射表逐项验收，命令行预览保留。 |
| chat stats 来源不统一 | 假数据/旧数据 | request id 原子绑定到每条消息；usage/timings/estimated/unknown 明确。 |
| 动效在重构中丢失或各自为政 | 界面反馈退化、导航空间感消失 | shell 第一阶段把 rail/view/dialog/seg/list/number motion 纳入截图与交互验收；reduced-motion 同步测。 |
| 多 GPU 数字错误 | 双卡用户被误导 | per-GPU/effective set；无法确定时未知，不求和。 |
| PR164/167 并行改动 settings/remote | merge conflict/重复 UI | 实施前 rebase；设置组按 PR 后合同设计，不复制 `/admin`。 |
| onboarding 依赖旧页面 export | 首次教程坏掉 | 拆组件时保持兼容层，item 270 再重写。 |
| 原生 JS 无框架下重复 markup 失控 | 维护成本上升 | 抽共享组件但不引入框架；纯 render helper + 小型 state adapter。 |

---

## 13. 验收标准

### 13.1 主路径

- 从“已选定推荐模型”的部署确认开始，普通路径最多一次主点击 `下载并启动`；从模型卡片开始最多三次主点击（选择/确认/必要的大存储确认不计为普通步骤）。
- 部署链各阶段如实显示；下载字节、校验/导入、启动、API validation 不互相伪装，普通阶段不逐个弹确认。
- validation 完成后按 §7.5 进入聊天或给出唯一完成 continuation。

### 13.2 功能不丢

- 本文 §5 的每一行都有目标归属；无“未映射”。
- launch profiles、extra args、命令行预览、device selection、MTP Auto/Off、PLE/mmproj/native pack、导入冲突、删除二次确认、engine rollback/smoke、远程密钥、防火墙、库迁移、诊断、反馈都可用。
- 项目说明、官网/仓库/release notes、GitHub sign-in/Star 都在设置/关于与项目可用；帮助不再承担其主归属。

### 13.3 路由与恢复

- §4 所有旧 hash 都落到目标位置，Back 不回弹。
- `#/downloads` 原型验收时，`#/downloads`、`#/models/params/<model-id>`、`#/models/find`、`#/prepare/config` 与至少一个既有对象页都必须可直达。
- reload 后 prepare/download 进度恢复；模型下载 v1 的活动任务、结束记录和可匹配 partial checkpoint 按 §7.4 如实恢复或标注，未来统一任务中心再按 `recoverable` 扩展。
- unknown view/tab fallback 保持。

### 13.4 真实性

- 无 fake data；估算标估算，未知标未知。
- 每条模型回答的 stats 与产生它的 request id 绑定，历史消息回看仍保留。
- effective GPU set 不确定时不求和。
- verified/unverified、来源、签名、镜像、engine version pinning 文案准确。

### 13.5 视觉/可访问性/平台

- 监控页线条图 + 数字同时存在。
- 参数高级区最多两层；关键解释有图形或图形+文字。
- zh-CN/en、light/dark、1600×900、窄窗口、125%/150%/200% DPI 截图验收。
- 键盘 tab/Enter/Esc、焦点管理、dialog focus、reduced motion 通过。
- rail/view/dialog/list/segmented/number tween 等既有动效不回退；reduced-motion 下降级为 opacity 或即时反馈。
- Windows 与 Linux CI 的 cargo/node tests 绿；必要时更新 mock backend。

### 13.6 安全与兼容

- 不降低签名更新、远程 key、防火墙、big action、write caps、library move gate、extra args validation。
- CLI/API 行为不变；`/admin` 与桌面设置不互相矛盾。
- 网络失败时本地模型、聊天、监控仍可用。

---

## 14. 需要 GPT酱在评审中确认的少数口径

主人已委托 GPT酱审核和批准；其余拆解按上述推荐执行，以下点由 GPT酱拍板，必要时再上升主人确认：

1. **进入聊天**：推荐“用户仍在部署页则自动进入；已主动离开则不拽回，只显示一个进入聊天按钮”。
2. **`#/models` 默认页**：推荐默认“我的模型”，空库空态引导去发现；`#/models/find` 仍可直达。
3. **并发部署**：推荐仍保持一个主部署任务；换模型启动新部署前明确确认是否取消旧任务。
4. **统计里的“累计”**：推荐按示例理解为“本轮输入+输出总 token”，不是会话历史累计。
5. **#219 版本切分**：推荐 0.1.8 只保留信息架构/入口方向，完整 schema/catalog 编辑器、JSON 写入路径、外部编辑监听和迁移放到 0.2.0 候选；这需要 owner 对原型的批准后才算数。
