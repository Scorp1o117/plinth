# Plinth 0.2.2 — release notes

## English

### User-facing changes

- Import and Hub messages are neutral about filename-derived family or companion assumptions, keep explicit missing-file facts, report unticked import entries as not imported, and make successful import receipts read-only.
- The in-library preview explains why preview is read-only and shows unverified local-registration clues without adding an action or claiming that a model is registered, runnable, or allowed to import. Single-group split previews may list shard parts not seen in the scan while noting that this does not prove files are missing on disk.
- Native Strata prepare refusals, human `plinth run --dry-run`, and human `plinth engine prepare` output show a neutral preparation-check note in English and Chinese while keeping the original diagnostic and machine-readable JSON unchanged.
- Basalt builds that declare support for single-file format version 2 can reuse legacy single-file v2 converted packs; unsupported derived packs are refused on reuse paths.
- Strata update selection and desktop update gating use trusted feed metadata and Strata component ordering for unified Windows HIP `q4_lite` packages.
- BYOK uncertain-turn copy warns that a manual resend may duplicate the message, so service records should be checked first; there is no automatic resend.
- CLI documentation includes a bilingual self-managed external-service example for Magnitude on `/inference/v1`.

### Technical groups and PRs

**Import, Hub, and preview**

- **[#608](https://github.com/Scorp1o117/plinth/pull/608)** — Local import preview warnings stay neutral, preserve the explicit missing-file evidence, and keep import allowed without verifying that the model can run.
- **[#609](https://github.com/Scorp1o117/plinth/pull/609)** — Successful import receipts are read-only, use imported ids for imported entries, report unticked entries as not imported, and refuse late or duplicate actions.
- **[#610](https://github.com/Scorp1o117/plinth/pull/610)** — Filename/listing-derived Hub missing-companion wording is neutral and keeps the explicit missing list; structural sidecar, metadata, and support details keep their previous wording.
- **[#613](https://github.com/Scorp1o117/plinth/pull/613)** — In-library preview shows unverified local-registration clues (`clue`, `no_clue`, `unknown`) as read-only status text without adding actions or exposing paths or manifest contents.
- **[#619](https://github.com/Scorp1o117/plinth/pull/619)** — Import guidance states that preview is read-only, that an inside-library folder cannot be imported from that screen, and that import adds the model without moving or rewriting originals.
- **[#623](https://github.com/Scorp1o117/plinth/pull/623)** — One incomplete standard GGUF split group can show shard parts not listed in the scan as a bounded name-only hint; it never claims files are missing on disk.
- **[#626](https://github.com/Scorp1o117/plinth/pull/626)** — Added scan-preview coverage for the single-group not-listed hint.
- **[#627](https://github.com/Scorp1o117/plinth/pull/627)** — Added Unix sibling-symlink runtime scan coverage that suppresses the not-listed hint on incomplete or unsafe listings.
- **[#628](https://github.com/Scorp1o117/plinth/pull/628)** — Added Windows directory-junction runtime scan coverage that suppresses the not-listed hint on incomplete or unsafe listings.

**Prepare, Strata checks, and CLI diagnostics**

- **[#612](https://github.com/Scorp1o117/plinth/pull/612)** — Native Strata prepare refusal preserves its structured cause code from a single probe through prepare-plan serialization while keeping the original reason and adding no paths or companion parameters.
- **[#622](https://github.com/Scorp1o117/plinth/pull/622)** — The desktop Prepare page uses the independent neutral `strata_prepare_unconfirmed` wording for the four native structured Strata causes; the shared `lib_strata_refused` wording and its other callers stay unchanged.
- **[#616](https://github.com/Scorp1o117/plinth/pull/616)** — Human `plinth run --dry-run` output shows the neutral preparation-check note for structured native Strata causes; JSON output, the original error, and exit codes remain unchanged, and its human dry-run CLI tests run in the Engine preview CI step.
- **[#624](https://github.com/Scorp1o117/plinth/pull/624)** — The human dry-run note says Plinth's preparation check did not pass instead of attributing the refusal to an engine run, and keeps the original error unchanged below it.
- **[#625](https://github.com/Scorp1o117/plinth/pull/625)** — Human `plinth engine prepare` output adds the same neutral preparation-check note for the four structured native Strata causes; JSON output and error codes remain untouched.
- **[#630](https://github.com/Scorp1o117/plinth/pull/630)** — Added command-level coverage for the human `plinth engine prepare` note, clean JSON output, the unchanged original error, exit code 1, and no created library or derived files.
- **[#632](https://github.com/Scorp1o117/plinth/pull/632)** — A failed Prepare plan offers an explicit manual replan, and unpinned selection plan keys include effective source order and endpoints; late answers from old settings or locations are dropped without clearing the current plan. Manual replan preserves explicit source, revision, and file and never starts a download or run.

**Engine packages and updates**

- **[#552](https://github.com/Scorp1o117/plinth/pull/552)** — Basalt builds whose `tools/model_file.py` declares reading single-file format version 2 (including the v0.10 `VERSION = 3`, `LEGACY_VERSION = 2` shape) can reuse legacy single-file v2 converted packs. Unsupported multi-part/v3 packs or incompatible declarations are refused on reuse paths without converting, switching, or modifying the existing pack, stamp, or verify marker.
- **[#554](https://github.com/Scorp1o117/plinth/pull/554)** — Strata updates match unified Windows HIP `q4_lite` packages from trusted feed metadata, select the unique latest compatible package across releases, validate every declared gfx family, order prereleases below final releases, and compare Strata component versions for desktop update gating. **It does not sign or issue an engine.**

**Merged BYOK copy and regression coverage**

- **[#614](https://github.com/Scorp1o117/plinth/pull/614)** — For an uncertain or stopped BYOK turn, the bilingual copy warns the user to check service records first because a manual resend may duplicate the message; there is no automatic resend.
- **[#615](https://github.com/Scorp1o117/plinth/pull/615)** — Added loopback TLS coverage for a body-read disconnect without a response.
- **[#617](https://github.com/Scorp1o117/plinth/pull/617)** — Added loopback TLS coverage for a truncated HTTP 200 response body.
- **[#620](https://github.com/Scorp1o117/plinth/pull/620)** — Added coverage for a reconfirmed manual resend after an uncertain loopback TLS turn.
- **[#621](https://github.com/Scorp1o117/plinth/pull/621)** — Added coverage for cancelling a reconfirmed BYOK loopback TLS attempt.
- **[#633](https://github.com/Scorp1o117/plinth/pull/633)** — Pinned prewritten confirmation vectors to `Document::new` and selected them in the Windows BYOK exact list.
- **[#634](https://github.com/Scorp1o117/plinth/pull/634)** — Added the stale-cancel-after-completed-review regression; the Windows CI exact BYOK list is **43/43**.

**Documentation**

- **[#611](https://github.com/Scorp1o117/plinth/pull/611)** — Added a bilingual self-managed local external-service example for Magnitude on `/inference/v1`. Registration is metadata-only and writes `{protocol, baseUrl}` under `external_services` in `settings.json`; Plinth stores no key, does not enable LAN or remote access, does not fetch the service, and does not host, start, stop, forward, or manage it. The example has not been tested against a live service and promises no compatibility.

### Upgrade and compatibility

- These changes are UI wording, read-only preview and diagnostic handling, update-package matching, and test coverage; they add no model conversion step and require no re-import of existing models.
- Existing Basalt single-file format v2 converted packs can be reused only when the selected build declares that format; multi-part/v3 derived packs are not claimed as supported and remain refused on reuse paths.
- Strata package matching relies on the existing trusted feed metadata and URL/size/checksum checks; #554 does not sign or issue an engine artifact.
- The Prepare plan cache change in #632 is limited to invalidation and explicit manual replanning; it does not fix HTTP 404 responses or guarantee backend caching.
- Unmerged BYOK work is not included in 0.2.2.

### Verification limits and open items

- Native desktop window and webview interaction has not been verified.
- Real external HTTPS calls (GitHub and release endpoints, and live external services) have not been exercised.
- RDNA4 engine upgrade and rollback have not been exercised or verified.
- Real model runs, engine loads, conversions, and inference have not been run.
- The Windows CI exact BYOK list for #634 passed **43/43**; the Linux initial loopback reset retried and passed, but the root cause is not yet known.
- Issues **#629, #551, and #631 remain open**.
- #632 does not resolve HTTP 404 or guarantee backend cache behavior; #554 does not sign or issue an engine.
- Installer, signing, publication, and end-to-end update paths are not covered by these verified results.

## 中文

### 用户变化

- 导入与 Hub 文案不再根据文件名推断族群或配套要求，保留明确缺失文件事实；回执把未勾选条目说明为未导入，并让成功回执保持只读。
- 模型库内预览说明预览为何只读，并展示未核验的本地登记线索；不新增操作，也不声称模型已登记、可运行或允许导入。单组 GGUF 分片预览可列出本次扫描未列出的分片编号，同时说明这不代表磁盘上一定缺失文件。
- 原生 Strata 准备拒绝、人类可读的 `plinth run --dry-run` 与 `plinth engine prepare` 输出增加中性的双语准备检查提示，同时保持原始诊断与机器可读 JSON 不变。
- 声明支持单文件格式版本 2 的 Basalt 构建可复用旧单文件 v2 转换包；不支持的派生包在复用路径上保持拒绝。
- Strata 更新选择与桌面更新门控对统一 Windows HIP `q4_lite` 包使用可信 feed 元数据与 Strata 组件版本顺序。
- BYOK 不确定回合文案提示手动重发可能重复发送，应先检查服务记录；不会自动重发。
- CLI 文档加入 Magnitude `/inference/v1` 自管本机外部服务的双语示例。

### 技术分组与 PR

**导入、Hub 与预览**

- **[#608](https://github.com/Scorp1o117/plinth/pull/608)** — 本地导入预览警告保持中性，保留扫描得到的明确缺失文件证据；仍允许导入，但不代表已验证模型可以运行。
- **[#609](https://github.com/Scorp1o117/plinth/pull/609)** — 成功导入回执保持只读，使用后端返回的已导入 ID，明确未勾选条目未导入，并拒绝迟到的或重复的导入操作。
- **[#610](https://github.com/Scorp1o117/plinth/pull/610)** — 源于文件名或仓库清单的 Hub 缺失配套提示改为中性表述并保留明确缺失列表；结构性 sidecar、元数据与支持详情维持原有文字。
- **[#613](https://github.com/Scorp1o117/plinth/pull/613)** — 模型库内预览以只读状态展示未核验的本地登记线索（`clue`、`no_clue`、`unknown`），不新增操作，也不暴露路径或清单内容。
- **[#619](https://github.com/Scorp1o117/plinth/pull/619)** — 导入指引说明预览为只读、库内文件夹不能在此页面导入，并说明导入会把模型加入模型库而不会移动或改写原文件。
- **[#623](https://github.com/Scorp1o117/plinth/pull/623)** — 对单个不完整的标准 GGUF 分片组，可通过仅基于文件名的有界提示列出本次扫描未列出的分片编号；不声称磁盘上一定缺失文件。
- **[#626](https://github.com/Scorp1o117/plinth/pull/626)** — 补充单组分片未列出提示的实际扫描预览测试覆盖。
- **[#627](https://github.com/Scorp1o117/plinth/pull/627)** — 补充 Unix 同级符号链接运行时扫描测试，确保不完整或不安全清单不产生未列出提示。
- **[#628](https://github.com/Scorp1o117/plinth/pull/628)** — 补充 Windows 目录联接（junction）运行时扫描测试，确保不完整或不安全清单不产生未列出提示。

**Prepare、Strata 检查与 CLI 诊断**

- **[#612](https://github.com/Scorp1o117/plinth/pull/612)** — 原生 Strata 准备拒绝在单次探测中保留结构化 cause 码并贯穿 prepare-plan 序列化，同时保留原始原因，不传递路径或配套参数。
- **[#622](https://github.com/Scorp1o117/plinth/pull/622)** — 桌面 Prepare 页对四类原生结构化 Strata 原因使用独立的中性文案 `strata_prepare_unconfirmed`；既有共享 `lib_strata_refused` 文案及其他调用方不变。
- **[#616](https://github.com/Scorp1o117/plinth/pull/616)** — 人类可读的 `plinth run --dry-run` 输出对结构化原生 Strata 原因显示中性准备检查提示；JSON 输出、原始错误与退出码不变，其人类可读 dry-run CLI 测试纳入 Engine preview CI。
- **[#624](https://github.com/Scorp1o117/plinth/pull/624)** — 人类可读 dry-run 提示说明 Plinth 的准备检查未通过，而非把拒绝归因于引擎运行，并原样保留下方原始错误。
- **[#625](https://github.com/Scorp1o117/plinth/pull/625)** — 人类可读的 `plinth engine prepare` 输出对四类结构化原生 Strata 原因增加同一中性准备检查提示；JSON 输出与错误码不变。
- **[#630](https://github.com/Scorp1o117/plinth/pull/630)** — 增加命令级覆盖：人类可读的 `plinth engine prepare` 提示、干净的 JSON 输出、原始错误保持完整、退出码 1，且不创建模型库或派生文件。
- **[#632](https://github.com/Scorp1o117/plinth/pull/632)** — Prepare 计划失败后提供显式手动重规划；未固定源的选择计划键纳入有效来源顺序与端点，旧设置或旧位置的晚到结果会被丢弃且不会清掉当前计划。手动重规划保留显式 source、revision 与 file，且绝不启动下载或运行。

**引擎包与更新**

- **[#552](https://github.com/Scorp1o117/plinth/pull/552)** — 若 Basalt 的 `tools/model_file.py` 声明可读单文件格式版本 2（包括 v0.10 的 `VERSION = 3`、`LEGACY_VERSION = 2` 声明形态），则允许复用旧单文件 v2 转换包。不支持的多分片/v3 包或不兼容声明在复用路径上会被拒绝，且不会转换、切换或修改现有包、stamp 与校验标记。
- **[#554](https://github.com/Scorp1o117/plinth/pull/554)** — Strata 更新从可信 feed 元数据匹配统一 Windows HIP `q4_lite` 包，跨 release 选择唯一最新兼容包，按每个声明的 gfx family 校验，将预发布版本排在正式版之前，并依据 Strata 组件版本顺序进行桌面更新门控。**未签发引擎。**

**已合并的 BYOK 文案与回归覆盖**

- **[#614](https://github.com/Scorp1o117/plinth/pull/614)** — BYOK 回合处于不确定或已停止等待状态时，双语文案提醒先查服务记录再手动重发，因为重发可能重复发送；不会自动重发。
- **[#615](https://github.com/Scorp1o117/plinth/pull/615)** — 增加回环 TLS 在无响应情况下读取正文断开的测试覆盖。
- **[#617](https://github.com/Scorp1o117/plinth/pull/617)** — 增加回环 TLS 截断 HTTP 200 响应正文的测试覆盖。
- **[#620](https://github.com/Scorp1o117/plinth/pull/620)** — 增加不确定回环 TLS 回合后重新确认并手动重发的测试覆盖。
- **[#621](https://github.com/Scorp1o117/plinth/pull/621)** — 增加取消已重新确认的 BYOK 回环 TLS 尝试的测试覆盖。
- **[#633](https://github.com/Scorp1o117/plinth/pull/633)** — 将预写确认向量固定到 `Document::new`，并选入 Windows BYOK 精确测试列表。
- **[#634](https://github.com/Scorp1o117/plinth/pull/634)** — 增加完成审查后旧取消为 stale 的回归测试；Windows CI 精确 BYOK 列表为 **43/43**。

**文档**

- **[#611](https://github.com/Scorp1o117/plinth/pull/611)** — 新增 Magnitude `/inference/v1` 自管本机外部服务的双语示例。登记仅为元数据写入，在 `settings.json` 的 `external_services` 下保存 `{protocol, baseUrl}`；不保存密钥、不开启局域网或远程访问、不访问该服务，也不托管、启动、停止、转发或管理它；未在真实服务上实测，不承诺兼容性。

### 升级与兼容

- 本批改动主要是界面文案、只读预览与诊断处理、更新包匹配与测试覆盖，不新增模型转换步骤，也不需要重新导入现有模型。
- 现有 Basalt 单文件格式 v2 转换包仅当所选构建声明支持该格式时才可复用；多分片/v3 派生包仍不声称支持，并在复用路径上保持拒绝。
- Strata 包匹配仍依赖现有可信 feed 元数据及 URL/大小/校验和检查；#554 未签发引擎制品。
- #632 的 Prepare 计划缓存改动仅限缓存失效与显式手动重规划，不解决 HTTP 404，也不保证后端缓存。
- 未合并的 BYOK 工作不包含在 0.2.2 中。

### 验证局限与开放项

- 原生桌面窗口与 WebView 交互尚未验证。
- 真实外部 HTTPS 调用（GitHub 与发布端点，以及真实外部服务）尚未实际执行。
- RDNA4 引擎升级与回退尚未执行或验证。
- 真实模型运行、引擎加载、转换与推理尚未执行。
- #634 的 Windows CI 精确 BYOK 列表已通过 **43/43**；Linux 初次回环重置重试通过，但根因尚未查明。
- **#629、#551、#631 继续开放**。
- #632 不解决 HTTP 404，也不保证后端缓存；#554 未签发引擎。
- 安装包、签名、发布及端到端升级路径不在已验证结果覆盖范围内。
