## English

Plinth 0.2.0 includes these core changes since 0.1.29: Basalt approved launches and MTP recovery refusal, Strata native/GGUF instance binding and verified package installation, CLI multi-instance per-model routing, explicit external inference service registration, and single-message BYOK confirmation.

### Basalt approved launches and pending MTP recovery refusal (#420, #532)

- Explicitly approved Basalt launches now go through the instance registry. The launch keeps the chosen model, projector choice (Off, the selected projector, or a resolved Auto choice) and installed build through planning, conversion readiness and launch. Approval is rechecked against current content, the chosen projector is locked even when packed into the model, and the route is checked and reserved before switching. Adoption is bound to the host attachment, runner identity and generation, and cleanup uses the published generation so a stale stop cannot retire a successor. Legacy definitions gain no synthetic approval; the existing llama.cpp and PolyStrata gates and defaults are unchanged.
- An approved Basalt start now checks the existing MTP recovery refusal immediately after locking the full input set (model shards, companions and projector), before preparing or resuming. A running MTP upgrade or an unfinished recovery journal is refused without preparing, converting or serving those inputs.

### Strata native/GGUF launches and verified package installation (#427, #526, #528, #529, #530)

- Approved native and GGUF Strata launches are bound to an existing persisted instance through an opt-in host bridge. The plan matches the selected installed build (including directory, executable, Python and Control), binds vision inputs, PLE, draft files, explicit overrides and cached preparation outputs, and stops before startup without starting a conversion when a required input is missing or changed. The instance creation time, definition, library and content evidence are checked again before publication, preserving generation checks and Control error details. The normal adapter selection path and defaults are unchanged unless the bridge pins a build.
- Separately imported external Strata drafters (#528) are locked and rechecked through their own import record while preserving their logical library ID and source-folder containment; arbitrary or unregistered external paths remain refused.
- Minimal verified Strata package installation (#526) verifies signed archive digests, sizes and extracted file tables through the existing trusted manifest and policy, rechecks manifest freshness on reopen and selection, and accounts for download charges. Failed installs roll back only artifacts owned by the current attempt and refund only bytes actually freed, so files still held by another hard link keep their occupancy charged. Cross-interruption recovery and L1/L2 persistent cleanup phases are not included in 0.2.0.
- Verified Strata pairs are registered outside the package in hidden `.strata-pair-*` locator records keyed by both package keys (#529), with a `strata_pair` locator field in `engine.json`. Old rows remain readable, hidden pair records are not reported as a third package in inventory, and reopen rechecks the binding.
- The desktop engine install entry and `plinth engine install --engine strata` (#530) resolve the explicit Engine and Control packages from the trusted Strata feed through the existing Updater trust path, install them through the verified package host, and register, reopen and recheck their out-of-package pair. Missing, ambiguous or untrusted feed targets are refused and catalog asset URL, size and SHA-256 are verified against the trusted target. Complete existing Strata builds are still discovered and linked without a download. Existing dry-run, `--only`, other engines, the old pinned path and existing trust sources are unchanged.

### CLI multi-instance per-model routing and failure isolation (#527, #531)

- Instance port-conflict refusals now name the affected instance (`instance_port_unowned` carries `alias`, `port` and `pid`) (#527). Desktop messages name that alias and the retry action starts only that instance, without automatic restart or touching another instance. The gateway's post-admission stop/failure guard reports the runner's actual state (`instance_failed`, `instance_stopping` or `instance_not_running`), so stopping or failing one instance leaves the healthy instance visible, operable and routed under its own model name.
- The CLI documentation now gives the complete two-instance flow: create definitions with `plinth instance create`, start one instance-mode gateway with `plinth serve --instances`, start each alias with `plinth instance start <alias>`, and use the same library for every command (#531). `GET /v1/models` lists every routed name (each instance's `alias` and optional `model_alias`); put one of those names in `model` to route by name, or use `/i/<alias>/v1/...` to fix the instance by path. Starting one instance does not stop another, and the desktop app keeps its single-workspace-model flow.

### Explicit external inference service registration only (#533)

- Settings -> Network -> External inference services and `plinth service list|add|remove --protocol openai|ollama BASE_URL [--settings FILE]` now let you explicitly register external inference service addresses in `settings.json`. Entries store only a protocol (`openai` or `ollama`, never inferred) and a canonical `baseUrl`; every trailing slash is stripped once at the end, a bare origin gets `/v1` or `/api`, middle path segments stay as given, and adding the same pair is idempotent. Invalid addresses (including credentials, queries, fragments, control characters, backslashes and `.`/`..` segments) and unknown or key-like fields are rejected without echoing the input.
- These entries are local metadata only and are explicitly marked `kind: "external"` / `local_instance: false`. Adding, listing or removing one never contacts, probes, discovers, forwards to, starts or routes the service, never requests a model list, never reads or collects a key, and never creates a local Plinth instance. Local instances remain separate under `plinth instance list`. Older settings files load with an empty external-services list, and no new IPC command or permission is added.

### Single-message BYOK confirmation (#441)

- Desktop Chat starts locally and stays the default. A local summary can be copied into a separate editable BYOK preview only by explicit action; the local draft, attachments, history and system messages stay out of the request, and nothing is sent automatically.
- Before a single BYOK request, the Windows host resolves the HTTPS endpoint and model and presents a scrollable, read-only native confirmation dialog with Cancel as the default. The host owns the immutable snapshot; Send requires the end-of-document marker to be visible and a complete UTF-16 readback matching that snapshot, so clipped or modified text cannot authorize a hidden tail. A ticket expires after 60 seconds and is consumed once. The host rechecks the binding under the credential lock through the first poll of the request; cancellation, revocation, replacement or window retirement before handoff prevents dispatch and produces zero connections. After handoff, stopping can discard late results but cannot guarantee recall. Existing HTTPS certificate and hostname checks remain and redirects are not followed.

### Compatibility and upgrade notes

- Plinth 0.2.0 is a newer minor release than 0.1.29 and all 0.1.x releases. The updater compares semantic versions and refuses versions lower than the installed one, so 0.2.0 is not downgraded to 0.1.x. Upgrading from 0.1.29 or older keeps models, settings, launch profiles and installed engines; no user files are deleted, moved, converted or evicted automatically. Older settings files without `external_services` load normally with an empty list.
- Fully exit any running Plinth 0.1.29 (or older) before upgrading, including the tray icon and any background instance. Then update in place on Windows through the built-in updater or by running the 0.2.0 x64 setup. Verify the published SHA-256 before running the setup.
- Mixed-version operation and cross-path or cross-channel upgrades are not guaranteed; do not mix components from different Plinth versions, and use one official package and update path.
- The Windows setup has no Authenticode signature; release delivery uses the updater signature. The Linux packages are unsigned as before. Strata cross-interruption package-install recovery and L1/L2 persistent cleanup are deferred to 0.2.x. External service entries are metadata only, and BYOK still requires the native confirmation before each single request.

### Verification and limits

- Windows main-machine acceptance verified the launch page and settings reopen flow, cancellation with zero connections, and external-service registration only.
- Not verified on real hardware: Basalt and Strata native and GGUF start, stop and conversion; actual multi-instance model routing; BYOK local summary extraction; and a confirmed successful single send with byte-for-byte consistency. These are not claimed to pass on real engines or GPUs.
- Physical Linux AMD startup, inference and long-term stability remain unverified. Real SMB disconnect/reconnect, real second physical-volume moves, real antivirus/indexer file locks, real engine/model conversion and real model inference are not claimed for this release.

### Technical links

- #420: https://github.com/Scorp1o117/plinth/pull/420
- #532: https://github.com/Scorp1o117/plinth/pull/532
- #427: https://github.com/Scorp1o117/plinth/pull/427
- #526: https://github.com/Scorp1o117/plinth/pull/526
- #528: https://github.com/Scorp1o117/plinth/pull/528
- #529: https://github.com/Scorp1o117/plinth/pull/529
- #530: https://github.com/Scorp1o117/plinth/pull/530
- #527: https://github.com/Scorp1o117/plinth/pull/527
- #531: https://github.com/Scorp1o117/plinth/pull/531
- #533: https://github.com/Scorp1o117/plinth/pull/533
- #441: https://github.com/Scorp1o117/plinth/pull/441

## 中文

Plinth 0.2.0 包含自 0.1.29 以来的这些核心变更：Basalt 明确批准启动与 MTP 恢复拒绝、Strata 原生/GGUF 实例绑定与校验包安装、CLI 多实例按模型路由、外部推理服务地址仅登记，以及 BYOK 单条消息确认。

### Basalt 明确批准启动与待恢复 MTP 拒绝（#420、#532）

- 经明确批准的 Basalt 启动现在通过实例注册表发布。启动过程在规划、转换就绪与启动阶段保留所选模型、投影器选择（Off、选定的投影器或解析出的 Auto）和已安装构建；按当前内容重新核对批准，即使投影器已打包进模型也锁定选定的投影器，并在切换前检查并预留路由。接管绑定到宿主附加关系、runner 身份和代次，清理按已发布代次执行，因此过期的停止不能退掉后继实例。旧定义不会获得伪造的批准；既有 llama.cpp 与 PolyStrata 门禁及默认值不变。
- 经批准的 Basalt 启动现在会在锁住完整输入集合（模型分片、同伴文件和投影器）后立即执行既有 MTP 恢复检查，再进入准备或恢复流程。正在运行的 MTP 升级或未完成的恢复日志会被拒绝，不会准备、转换或服务这些输入。

### Strata 原生/GGUF 启动与校验包安装（#427、#526、#528、#529、#530）

- 经批准的原生与 GGUF Strata 启动通过可选的宿主桥接绑定到已持久化的现有实例。计划匹配选定的已安装构建（含目录、可执行文件、Python 与 Control），绑定视觉输入、PLE、草稿文件、显式覆盖项和缓存准备结果；所需输入缺失或变化时在启动前停止，不会启动转换。发布前还会核对实例创建时间、定义、库与内容证据，保留代次检查和 Control 错误详情。除非桥接固定构建，正常适配器选择路径与默认值不变。
- 单独导入的外部 Strata drafter（#528）使用自己的导入记录加锁并复核，同时保留其逻辑库 ID 和源目录约束；任意或未登记的外部路径仍被拒绝。
- 最小校验 Strata 包安装（#526）通过既有可信清单与策略校验签名归档摘要、大小和解出的文件表，在重新打开和选择时复核清单新鲜度，并计入下载占用。安装失败只回滚本次尝试拥有的产物，且只退还真已释放的字节，因此仍被其他硬链接占用的文件会保留占用计费。0.2.0 不包含跨中断恢复及 L1/L2 持久清理阶段。
- 校验通过的 Strata 包对在包外以隐藏的 `.strata-pair-*` 定位记录登记，键由两个包键共同组成（#529），并在 `engine.json` 中保留 `strata_pair` 定位字段。旧行仍可读取，隐藏的包对记录不会在清单中显示为第三个包，重新打开时会复核绑定。
- 桌面引擎安装入口和 `plinth engine install --engine strata`（#530）通过既有 Updater 信任路径从可信 Strata feed 解析显式的 Engine 与 Control 包，经校验包宿主安装后登记、重新打开并复核包外配对。缺失、歧义或不可信的 feed 目标会被拒绝，目录资产的 URL、大小与 SHA-256 会对照可信目标校验。完整的外部 Strata 构建仍会被发现并直接链接，无需下载。既有 dry-run、`--only`、其他引擎、旧固定路径和既有信任来源不变。

### CLI 多实例按模型路由与故障隔离（#527、#531）

- 实例端口冲突拒绝现在会指出受影响的实例（`instance_port_unowned` 携带 `alias`、`port` 与 `pid`）（#527）。桌面提示会写出该别名，重试操作只启动该实例，不会自动重启或触碰其他实例。网关在准入后的停止/失败保护会按 runner 实际状态返回（`instance_failed`、`instance_stopping` 或 `instance_not_running`），因此停止或失败一个实例后，健康实例仍可见、可操作并按自己的模型名路由。
- CLI 文档现在给出完整的两实例流程：用 `plinth instance create` 写定义，用 `plinth serve --instances` 启动实例模式网关，再用 `plinth instance start <别名>` 分别启动，并让所有命令使用同一个库（#531）。`GET /v1/models` 会列出全部实际路由名（每个实例的 `alias` 与可选 `model_alias`）；把其中的名字填进请求的 `model` 即可按名路由，或用 `/i/<别名>/v1/...` 按路径固定实例。启动一个实例不会停掉另一个；桌面端仍保持单工作区模型流程。

### 外部推理服务地址仅登记（#533）

- 设置 -> 网络 -> 外部推理服务与 `plinth service list|add|remove --protocol openai|ollama BASE_URL [--settings FILE]` 现在允许在 `settings.json` 中显式登记外部推理服务地址。条目只保存协议（`openai` 或 `ollama`，不自动推断）和规范化后的 `baseUrl`；末尾所有斜线只在末尾一次性去除，裸源会补上 `/v1` 或 `/api`，中间路径段保持原样，重复添加同一对协议与地址是幂等的。非法地址（包括凭据、查询参数、片段、控制字符、反斜杠以及 `.`/`..` 路径段）和未知或类似密钥的字段会被拒绝，且不回显输入。
- 这些条目只是本地元数据，并明确标为 `kind: "external"` / `local_instance: false`。添加、列出或移除都不会连接、探测、发现、转发、启动或路由该服务，不会请求模型列表，不会读取或收集密钥，也不会创建本地 Plinth 实例。本地实例仍在 `plinth instance list` 中单独管理。旧设置文件加载时外部服务列表为空，且不新增 IPC 命令或权限。

### BYOK 单条消息确认（#441）

- 桌面 Chat 默认本地启动。只有显式操作才能把本地摘要复制到独立的可编辑 BYOK 预览框；本地草稿、附件、历史和系统消息不会进入请求，也不会自动发送。
- 发送单条 BYOK 请求前，Windows 宿主会解析 HTTPS 端点与模型，并显示可滚动、只读的原生确认对话框，默认按钮为取消。宿主持有不可变快照；发送要求能看到文末结束标记，且完整 UTF-16 回读与快照完全一致，因此被裁剪或修改的文本不能授权隐藏尾部。票据 60 秒后过期且只能使用一次。宿主在凭据锁下重新核对绑定，并持续到请求首次轮询；交接前取消、撤销、替换或窗口退役会阻止派发，产生零连接。交接后停止可丢弃迟到结果，但不能保证撤回已发出的请求。既有 HTTPS 证书与主机名校验保持不变，且不跟随重定向。

### 兼容性与升级说明

- Plinth 0.2.0 比 0.1.29 及所有 0.1.x 版本都新。更新器按语义化版本比较并拒绝低于已安装版本的清单，因此 0.2.0 不会被降级到 0.1.x。从 0.1.29 或更早版本升级会保留模型、设置、启动配置和已安装引擎；不会自动删除、移动、转换或驱逐用户文件。没有 `external_services` 的旧设置文件会正常加载，外部服务列表为空。
- 升级前请完全退出正在运行的 Plinth 0.1.29（或更早版本），包括托盘图标和任何后台实例。随后在 Windows 上通过内置更新器或运行 0.2.0 x64 安装包原地升级。运行安装包前请核对已发布的 SHA-256。
- 不保证混版运行，也不保证跨路径、跨渠道升级；不要混用不同 Plinth 版本的组件，请使用同一个官方包和更新渠道。
- Windows 安装包没有 Authenticode 签名，发布采用更新器签名。Linux 包仍与以前一样不签名。Strata 跨中断安装恢复及 L1/L2 持久清理推迟到 0.2.x。外部服务条目只是元数据，BYOK 每次发送单条请求前仍需要原生确认。

### 验证与边界

- Windows 主力机验收已核实：启动页面与设置重开流程、取消产生零连接、外部推理服务仅登记通过。
- 未实机验证：Basalt 和 Strata 原生及 GGUF 的启停与转换、多实例实际模型路由、BYOK 本地摘要提取，以及确认后成功发送单条消息和字节一致。不宣称这些项在真实引擎或 GPU 上通过。
- 物理 Linux AMD 机器上的启动、推理与长期稳定性仍未验证。本发布也不宣称真实 SMB 断线重连、真实第二物理卷迁移、真实杀毒/索引器文件占用、真实引擎/模型转换或真实模型推理通过。

### 技术链接

- #420: https://github.com/Scorp1o117/plinth/pull/420
- #532: https://github.com/Scorp1o117/plinth/pull/532
- #427: https://github.com/Scorp1o117/plinth/pull/427
- #526: https://github.com/Scorp1o117/plinth/pull/526
- #528: https://github.com/Scorp1o117/plinth/pull/528
- #529: https://github.com/Scorp1o117/plinth/pull/529
- #530: https://github.com/Scorp1o117/plinth/pull/530
- #527: https://github.com/Scorp1o117/plinth/pull/527
- #531: https://github.com/Scorp1o117/plinth/pull/531
- #533: https://github.com/Scorp1o117/plinth/pull/533
- #441: https://github.com/Scorp1o117/plinth/pull/441
