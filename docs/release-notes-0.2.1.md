## English

Plinth 0.2.1 includes these changes since 0.2.0: NInfer engine support with build discovery and native `.ninfer` packs, a local single-use confirmation gate for the first built-in MCP tool, isolated Inkling 2 preview recognition, installed engine build reporting and pointer hints, clearer import/export/binding preview guidance, and BYOK summary confirmation hardening. No existing engine, routing or update default is changed.

### NInfer engine support with build discovery and native `.ninfer` packs (#437)

- NInfer is supported as a locally supplied native `.ninfer` engine used in place: the pack and its adjacent DLLs are read and launched where they are, with no install, conversion, download or copy. Model records are built from the pack header, and optional n-gram table overrides are not accepted as standalone models. Discovery builds on the existing shape-engine candidate search without inventing a build for unrelated programs.
- NInfer is a separate engine family from Basalt, Strata and the llama.cpp builds. Existing engine selection, routes and defaults are unchanged. The desktop command helper (`ninfercmd`) and the CLI review tests cover the read-only discovery and record-formation paths.

### Local MCP single-use list confirmation (#534)

- The first built-in side-effect-free local MCP tool, `plinth_list_models`, now has an explicit host-side single-use confirmation gate (`lib/mcp-confirmed-tool.mjs`). Discovery publication consent stays separate: confirming a call never grants model IDs, changes a source or widens consent.
- `prepareCall` validates only `tools/call` for `plinth_list_models` with omitted or empty object arguments and returns a frozen ticket naming the exact tool and canonical arguments `{}`. `confirmCall` requires the original ticket object (cloned, spread or cross-host tickets are rejected), consumes the pending confirmation before execution so a duplicate or delayed confirmation cannot run the tool twice, and a new call retires any older pending confirmation. `_meta` is ignored as protocol metadata and never authorizes a call.
- The built-in list tool returns the already-approved model projection once and uses no shell, external request, filesystem read, credential or personal data.

### Isolated Inkling 2 preview recognition (#389, #605)

- An isolated, read-only, additive preview module reads an Inkling 2 Strata pack's Section 0 manifest and previews its five pre-exported o200k tokenizer files, with bounded decompression and strict path checks. A family is established only from manifest fields, never from a file or folder name; unknown and conflicting evidence return their own outcomes and are never guessed.
- This preview is not wired to any engine launch, install, conversion or download path and does not alter the Qwen4 route. It is a recognition/preview capability only, not a startable engine; existing Strata shapes and engines are unchanged.

### Installed engine builds on Engines and pointer/prepare hints (#523, #546, #549, #553, #561, #572, #565)

- Engines now reports the installed engine builds and the exact active and previous builds from `engine_list` roles without exposing paths, instead of guessing an active build. The llama.cpp build list is shown from installed builds without paths.
- Specialist engine builds show read-only pointer state hints, abnormal engine pointer hints offer a safe Prepare entry beside them, and custom engine previews carry a collapsible binding/unbinding note. A fixed bilingual engine check hint replaces the network-only hint.
- Settings gains an optional local interface font setting (`font.js`) that changes only the local UI font.

### Import, export and binding preview guidance (#558, #559, #563, #564, #568, #570, #574, #579, #580, #583, #586, #590, #596, #600, #601)

- In-library preview guidance covers standard split GGUF filename hints, unlisted standard shard parts, mixed-weights hints for standalone GGUFs versus shard and companion conflicts, and no-write guidance for library-internal folders. A generic standard split GGUF filename hint is shown in in-library preview, and an optional `local_model_top_level` preview count signal falls back strictly to existing links.
- Local author tools gain read-only export preview metadata and a read-only revoke preview in the local binding CLI, documented in a bilingual read-only guide for hand-placed split GGUF packs. Export preview and revoke preview keep their existing isolation and never modify the selected files.
- Catalog submissions require explicit preview and confirmation; withdrawal keeps its old-confirmation behavior; unlisted standard shard parts are called out separately. The market selection checks are selected in CI.

### BYOK summary confirmation refinements (#441, #535, #547, #577, #584, #588, #594, #595, #599, #603, #604)

- BYOK summary handoff now preserves the summary bytes through the host and covers host-confirmed TLS receive once, target-switch and edited-summary byte regressions, pending-review edit reset, and isolation from the local draft. Definitely-unsent prepare failures are distinguished from unknown turn outcomes so a manual resend after an uncertain stop does not double-send.
- Confirming a summary preview now replaces a parked external draft only after explicit confirmation; cancel keeps the parked external draft evidence. Post-confirm failure warnings precede retry. The Windows BYOK CI now runs edited-summary TLS and controlled failure regressions.
- The `#604` change adds only one guarded, default-ignored real native-dialog LF/Unicode cancel acceptance test (requires `PLINTH_BYOK_NATIVE_DIALOG_ISOLATED=1` on an isolated interactive Windows desktop); it is not run in normal suites and is not a parked-draft change.

### External service drafts and settings save failures (#533, #542)

- Settings keeps the external service draft when saving fails and reports the save failure instead of discarding the entered address. External services remain explicit local metadata only and never contact, probe or route a service.

### Engine, OCR/purpose hints, catalog and diagnostics (#536, #537, #541, #543, #545, #548, #555, #560, #566, #582, #589, #591, #597, #598, #602, #606, #607)

- Prepare shows OCR and image purpose hints from the GGUF architecture; non-Qwen4 Strata packs are explained without Qwen4 companion requirements; Basalt converter guidance is corrected for imported builds and CPU conversion/Blackwell main-card copies, and Basalt KV evidence is copied by build version.
- The signed engine manifest mirror fallback is covered by tests. Refused Pi author edits show fixed recovery guidance. Package host result race is fixed and the Linux modelmeta removal test is isolated.
- Engine dry-run download, unpacked and freed byte scope is clarified. CAS dedup wording and engine unpacked space guidance are scoped, and three existing i18n punctuation failures are fixed. The workspace-deps group is bumped with four updates without changing the workspace version lock.

### Compatibility and upgrade notes

- Plinth 0.2.1 is a newer minor release than 0.2.0 and all 0.1.x releases. The updater compares semantic versions and refuses versions lower than the installed one, so 0.2.1 is not downgraded to 0.2.0 or 0.1.x. Upgrading keeps models, settings, launch profiles and installed engines; no user files are deleted, moved, converted or evicted automatically.
- Fully exit any running Plinth before upgrading, including the tray icon and any background instance. Then update in place on Windows through the built-in updater or by running the 0.2.1 x64 setup. Verify the published SHA-256 before running the setup.
- Mixed-version operation and cross-path or cross-channel upgrades are not guaranteed; do not mix components from different Plinth versions, and use one official package and update path.
- The Windows setup has no Authenticode signature; release delivery uses the updater signature. The Linux packages are unsigned as before. No signing, tag, draft or release is performed by the offline precheck.

### Verification and limits

- Offline precheck ran UI/i18n and targeted Node and Python suites in an isolated workspace with synthetic temporary data only; Node suite 106/106 passed (105/106 without `pwsh` on PATH; the release-build e2e passed 7/7 with `pwsh`), Python suites 32 passed with 7 platform skips (POSIX ownership/mode and open-file replacement tests on Windows), and i18n key parity is 3766 + 49 keys with zero missing and zero empty values.
- Not verified on real hardware or real engines: NInfer mixed-hardware real-machine runs; Basalt and Strata native and GGUF start, stop and conversion; actual multi-instance model routing; BYOK real native-dialog LF/Unicode acceptance, local summary extraction and a confirmed successful single send. BYOK tests are stub/simulated boundaries only.
- Route checking (`check-routes.mjs`) requires `playwright-core` and a browser, which are not available in this offline precheck; it is recorded as a coverage gap, not a code failure. Physical Linux AMD startup, inference and long-term stability remain unverified.

### Technical links

- #437: https://github.com/Scorp1o117/plinth/pull/437
- #534: https://github.com/Scorp1o117/plinth/pull/534
- #389: https://github.com/Scorp1o117/plinth/pull/389
- #605: https://github.com/Scorp1o117/plinth/pull/605
- #523: https://github.com/Scorp1o117/plinth/pull/523
- #546: https://github.com/Scorp1o117/plinth/pull/546
- #549: https://github.com/Scorp1o117/plinth/pull/549
- #553: https://github.com/Scorp1o117/plinth/pull/553
- #561: https://github.com/Scorp1o117/plinth/pull/561
- #572: https://github.com/Scorp1o117/plinth/pull/572
- #565: https://github.com/Scorp1o117/plinth/pull/565
- #558: https://github.com/Scorp1o117/plinth/pull/558
- #559: https://github.com/Scorp1o117/plinth/pull/559
- #563: https://github.com/Scorp1o117/plinth/pull/563
- #564: https://github.com/Scorp1o117/plinth/pull/564
- #568: https://github.com/Scorp1o117/plinth/pull/568
- #570: https://github.com/Scorp1o117/plinth/pull/570
- #574: https://github.com/Scorp1o117/plinth/pull/574
- #579: https://github.com/Scorp1o117/plinth/pull/579
- #580: https://github.com/Scorp1o117/plinth/pull/580
- #583: https://github.com/Scorp1o117/plinth/pull/583
- #586: https://github.com/Scorp1o117/plinth/pull/586
- #590: https://github.com/Scorp1o117/plinth/pull/590
- #596: https://github.com/Scorp1o117/plinth/pull/596
- #600: https://github.com/Scorp1o117/plinth/pull/600
- #601: https://github.com/Scorp1o117/plinth/pull/601
- #441: https://github.com/Scorp1o117/plinth/pull/441
- #535: https://github.com/Scorp1o117/plinth/pull/535
- #547: https://github.com/Scorp1o117/plinth/pull/547
- #577: https://github.com/Scorp1o117/plinth/pull/577
- #584: https://github.com/Scorp1o117/plinth/pull/584
- #588: https://github.com/Scorp1o117/plinth/pull/588
- #594: https://github.com/Scorp1o117/plinth/pull/594
- #595: https://github.com/Scorp1o117/plinth/pull/595
- #599: https://github.com/Scorp1o117/plinth/pull/599
- #603: https://github.com/Scorp1o117/plinth/pull/603
- #604: https://github.com/Scorp1o117/plinth/pull/604
- #533: https://github.com/Scorp1o117/plinth/pull/533
- #542: https://github.com/Scorp1o117/plinth/pull/542
- #536: https://github.com/Scorp1o117/plinth/pull/536
- #537: https://github.com/Scorp1o117/plinth/pull/537
- #541: https://github.com/Scorp1o117/plinth/pull/541
- #543: https://github.com/Scorp1o117/plinth/pull/543
- #545: https://github.com/Scorp1o117/plinth/pull/545
- #548: https://github.com/Scorp1o117/plinth/pull/548
- #555: https://github.com/Scorp1o117/plinth/pull/555
- #560: https://github.com/Scorp1o117/plinth/pull/560
- #566: https://github.com/Scorp1o117/plinth/pull/566
- #582: https://github.com/Scorp1o117/plinth/pull/582
- #589: https://github.com/Scorp1o117/plinth/pull/589
- #591: https://github.com/Scorp1o117/plinth/pull/591
- #597: https://github.com/Scorp1o117/plinth/pull/597
- #598: https://github.com/Scorp1o117/plinth/pull/598
- #602: https://github.com/Scorp1o117/plinth/pull/602
- #606: https://github.com/Scorp1o117/plinth/pull/606
- #607: https://github.com/Scorp1o117/plinth/pull/607

## 中文

Plinth 0.2.1 包含自 0.2.0 以来的这些变更：NInfer 引擎支持与构建发现及原生 `.ninfer` 包、首个内置 MCP 工具的本地单次确认门、独立的 Inkling 2 预览识别、已安装引擎构建报告与指针提示、更清晰的导入/导出/绑定预览指引，以及 BYOK 摘要确认加固。现有引擎、路由或更新默认值均未改变。

### NInfer 引擎支持、构建发现与原生 `.ninfer` 包（#437）

- NInfer 作为本地提供的原生 `.ninfer` 引擎就地使用：包与其旁置 DLL 原地读取和启动，不安装、不转换、不下载、不复制。模型记录由包头生成，可选的 n-gram 表覆盖文件不会被当作独立模型。构建发现复用既有形状引擎候选搜索，不把无关程序臆造为构建。
- NInfer 是独立于 Basalt、Strata 与 llama.cpp 构建的引擎家族。现有引擎选择、路由和默认值不变。桌面命令辅助（`ninfercmd`）与 CLI 审查测试覆盖只读发现与记录形成路径。

### 本地 MCP 单次列表确认（#534）

- 首个内置、无副作用的本地 MCP 工具 `plinth_list_models` 现在带有宿主侧显式单次确认门（`lib/mcp-confirmed-tool.mjs`）。发现发布同意保持独立：确认一次调用从不授予模型 ID、不改来源、不放宽同意。
- `prepareCall` 只接受针对 `plinth_list_models`、参数省略或为空对象 `{}` 的 `tools/call`，返回冻结票据，票据写明确切工具与规范参数 `{}`。`confirmCall` 要求原始票据对象（克隆、展开或跨宿主票据被拒绝），并在执行前消耗待确认项，因此重复或延迟的确认无法再次运行工具；新调用会先作废旧确认。`_meta` 作为协议元数据被忽略，从不授权调用。
- 内置列表工具只返回已批准的模型投影一次，不使用 shell、外部请求、文件系统读取、凭据或个人数据。

### 独立 Inkling 2 预览识别（#389、#605）

- 一个独立、只读、附加的预览模块读取 Inkling 2 Strata 包的 Section 0 manifest，并预览其五个预导出的 o200k 分词文件，带有有界解压与严格路径检查。家族只依据 manifest 字段确定，从不依据文件或文件夹名；未知与冲突证据返回各自结果，从不猜测。
- 该预览未接到任何引擎启动、安装、转换或下载路径，也不改变 Qwen4 路由。它只是识别/预览能力，不是可启动引擎；现有 Strata 形状与引擎不变。

### Engines 页已安装引擎构建与指针/准备提示（#523、#546、#549、#553、#561、#572、#565）

- Engines 现在从 `engine_list` 角色报告已安装引擎构建以及确切的活动与上一个构建，不暴露路径，不再猜测活动构建。已安装的 llama.cpp 构建列表在不暴露路径的情况下显示。
- 专用引擎构建显示只读指针状态提示，异常引擎指针提示旁提供安全的 Prepare 入口，自定义引擎预览附带可折叠绑定/解绑说明。固定的双语引擎检查提示取代仅网络提示。
- 设置新增可选的本地界面字体设置（`font.js`），仅改变本地 UI 字体。

### 导入、导出与绑定预览指引（#558、#559、#563、#564、#568、#570、#574、#579、#580、#583、#586、#590、#596、#600、#601）

- 库内预览指引覆盖标准分片 GGUF 文件名提示、未列出的标准分片部件、独立 GGUF 与分片/伴随冲突的混合权重提示，以及库内文件夹的无写入指引。库内预览显示通用的标准分片 GGUF 文件名提示，可选的 `local_model_top_level` 预览计数信号严格回退到既有链接。
- 本地作者工具获得只读导出的预览元数据与本地绑定 CLI 的只读撤销预览，并提供手放分片 GGUF 的双语只读指南。导出预览与撤销预览保持既有隔离，从不修改所选文件。
- 目录提交要求显式预览与确认；撤回保留旧的确认行为；未列出的标准分片部件单独提示。市场选择检查已纳入 CI。

### BYOK 摘要确认改进（#441、#535、#547、#577、#584、#588、#594、#595、#599、#603、#604）

- BYOK 摘要交接现在通过宿主保留摘要字节，并覆盖宿主确认的 TLS 接收一次、目标切换与已编辑摘要字节回归、待审编辑重置以及与本地草稿的隔离。确定未发送的准备失败与未知轮次结果被区分开，因此在不确定停止后手动重发不会重复发送。
- 确认摘要预览现在只在显式确认后替换停驻的外部草稿；取消保留停驻外部草稿证据。确认后的失败警告先于重试给出。Windows BYOK CI 现在运行已编辑摘要 TLS 与受控失败回归。
- `#604` 变更仅新增一个受保护的、默认忽略的真实原生弹窗 LF/Unicode 取消验收测试（需 `PLINTH_BYOK_NATIVE_DIALOG_ISOLATED=1` 且处于隔离交互式 Windows 桌面）；常规套件不运行它，且它不是停驻草稿变更。

### 外部服务草稿与设置保存失败（#533、#542）

- 保存失败时设置保留外部服务草稿并报告保存失败，而不是丢弃已输入的地址。外部服务仍仅是显式本地元数据，从不联系、探测或路由服务。

### 引擎、OCR/用途提示、目录与诊断（#536、#537、#541、#543、#545、#548、#555、#560、#566、#582、#589、#591、#597、#598、#602、#606、#607）

- Prepare 页依据 GGUF 架构显示 OCR 与图像用途提示；非 Qwen4 Strata 包在不要求 Qwen4 伴随文件的前提下解释；Basalt 转换器指引针对导入构建、CPU 转换与 Blackwell 主卡复制做了更正，Basalt KV 证据按构建版本复制。
- 已签名引擎清单镜像回退有测试覆盖。被拒绝的 Pi 作者编辑显示固定恢复指引。包宿主结果竞态被修复，Linux modelmeta 移除测试被隔离。
- 澄清引擎 dry-run 下载、解包与释放字节范围。限定 CAS 去重措辞与引擎解包空间指引，并修复三处既有 i18n 标点失败。工作区依赖组升级四项，但不改工作区版本锁。

### 兼容性与升级说明

- Plinth 0.2.1 是比 0.2.0 及所有 0.1.x 更新的次版本。更新器比较语义版本并拒绝低于已安装版本的版本，因此 0.2.1 不会被降级到 0.2.0 或 0.1.x。升级保留模型、设置、启动配置与已安装引擎；不会自动删除、移动、转换或驱逐任何用户文件。
- 升级前请完全退出正在运行的 Plinth，包括托盘图标和任何后台实例。然后在 Windows 上通过内置更新器或运行 0.2.1 x64 安装包就地更新。运行安装包前请核对已发布的 SHA-256。
- 不保证混合版本运行或跨路径/跨渠道升级；不要混用不同 Plinth 版本组件，并使用一个官方包与更新路径。
- Windows 安装包没有 Authenticode 签名；发布交付走更新器签名。Linux 包与之前一样未签名。离线预检不执行签名、打标签、草稿或发布。

### 验证与边界

- 离线预检在隔离工作区仅用合成临时数据运行 UI/i18n 及定向 Node 与 Python 套件；Node 套件 106/106 通过（无 PATH 中 `pwsh` 时 105/106；补 `pwsh` 后 release-build e2e 7/7），Python 套件 32 通过、7 项平台跳过（Windows 上为 POSIX 所有权/权限与打开文件替换类测试），i18n 键对等为 3766 + 49 键、零缺失零空值。
- 未在真实硬件或真实引擎上验证：NInfer 混合硬件真机运行；Basalt 与 Strata 原生及 GGUF 启停与转换；实际多实例模型路由；BYOK 真实原生弹窗 LF/Unicode 验收、本地摘要提取以及确认后成功发送单条消息。BYOK 测试仅为桩件/模拟边界。
- 路由检查（`check-routes.mjs`）需要 `playwright-core` 与浏览器，在本离线预检中不可用；如实记录为覆盖缺口，非代码失败。物理 Linux AMD 启动、推理与长稳仍未验证。

### 技术链接

- #437: https://github.com/Scorp1o117/plinth/pull/437
- #534: https://github.com/Scorp1o117/plinth/pull/534
- #389: https://github.com/Scorp1o117/plinth/pull/389
- #605: https://github.com/Scorp1o117/plinth/pull/605
- #523: https://github.com/Scorp1o117/plinth/pull/523
- #546: https://github.com/Scorp1o117/plinth/pull/546
- #549: https://github.com/Scorp1o117/plinth/pull/549
- #553: https://github.com/Scorp1o117/plinth/pull/553
- #561: https://github.com/Scorp1o117/plinth/pull/561
- #572: https://github.com/Scorp1o117/plinth/pull/572
- #565: https://github.com/Scorp1o117/plinth/pull/565
- #558: https://github.com/Scorp1o117/plinth/pull/558
- #559: https://github.com/Scorp1o117/plinth/pull/559
- #563: https://github.com/Scorp1o117/plinth/pull/563
- #564: https://github.com/Scorp1o117/plinth/pull/564
- #568: https://github.com/Scorp1o117/plinth/pull/568
- #570: https://github.com/Scorp1o117/plinth/pull/570
- #574: https://github.com/Scorp1o117/plinth/pull/574
- #579: https://github.com/Scorp1o117/plinth/pull/579
- #580: https://github.com/Scorp1o117/plinth/pull/580
- #583: https://github.com/Scorp1o117/plinth/pull/583
- #586: https://github.com/Scorp1o117/plinth/pull/586
- #590: https://github.com/Scorp1o117/plinth/pull/590
- #596: https://github.com/Scorp1o117/plinth/pull/596
- #600: https://github.com/Scorp1o117/plinth/pull/600
- #601: https://github.com/Scorp1o117/plinth/pull/601
- #441: https://github.com/Scorp1o117/plinth/pull/441
- #535: https://github.com/Scorp1o117/plinth/pull/535
- #547: https://github.com/Scorp1o117/plinth/pull/547
- #577: https://github.com/Scorp1o117/plinth/pull/577
- #584: https://github.com/Scorp1o117/plinth/pull/584
- #588: https://github.com/Scorp1o117/plinth/pull/588
- #594: https://github.com/Scorp1o117/plinth/pull/594
- #595: https://github.com/Scorp1o117/plinth/pull/595
- #599: https://github.com/Scorp1o117/plinth/pull/599
- #603: https://github.com/Scorp1o117/plinth/pull/603
- #604: https://github.com/Scorp1o117/plinth/pull/604
- #533: https://github.com/Scorp1o117/plinth/pull/533
- #542: https://github.com/Scorp1o117/plinth/pull/542
- #536: https://github.com/Scorp1o117/plinth/pull/536
- #537: https://github.com/Scorp1o117/plinth/pull/537
- #541: https://github.com/Scorp1o117/plinth/pull/541
- #543: https://github.com/Scorp1o117/plinth/pull/543
- #545: https://github.com/Scorp1o117/plinth/pull/545
- #548: https://github.com/Scorp1o117/plinth/pull/548
- #555: https://github.com/Scorp1o117/plinth/pull/555
- #560: https://github.com/Scorp1o117/plinth/pull/560
- #566: https://github.com/Scorp1o117/plinth/pull/566
- #582: https://github.com/Scorp1o117/plinth/pull/582
- #589: https://github.com/Scorp1o117/plinth/pull/589
- #591: https://github.com/Scorp1o117/plinth/pull/591
- #597: https://github.com/Scorp1o117/plinth/pull/597
- #598: https://github.com/Scorp1o117/plinth/pull/598
- #602: https://github.com/Scorp1o117/plinth/pull/602
- #606: https://github.com/Scorp1o117/plinth/pull/606
- #607: https://github.com/Scorp1o117/plinth/pull/607
