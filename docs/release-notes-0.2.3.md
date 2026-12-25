# Plinth 0.2.3 — release notes

## English

### User-facing changes

- The BYOK chat guide (`docs/byok-chat-guide.md`) is now included and linked from both English and Chinese README tables ([#638](https://github.com/Scorp1o117/plinth/pull/638)). Its section on including the previous round is explicitly marked **Not yet released — preview only**: those preview controls are not part of this release.
- The BYOK profile dialog now keeps a persistent draft-loss warning visible while a saved profile exists and includes that warning in the removal confirmation. English and Chinese copy were added ([#639](https://github.com/Scorp1o117/plinth/pull/639)), together with a static markup guard for the real dialog ([#640](https://github.com/Scorp1o117/plinth/pull/640)).
- Empty or whitespace-only BYOK replies are now treated as failed turns rather than a successful reply or a completed round ([#643](https://github.com/Scorp1o117/plinth/pull/643)). This blank-reply handling is included starting with v0.2.3. It is not retried automatically; a manual resend may duplicate the request or charge, so check the provider's records first. Both language sections of the guide state the v0.2.3 boundary.
- The guide clarifies that saving or removing an external BYOK profile may clear an unsent external preview draft before the operation completes, even if saving or removal fails ([#642](https://github.com/Scorp1o117/plinth/pull/642)), and clarifies blank-reply and multi-round failure guidance ([#644](https://github.com/Scorp1o117/plinth/pull/644)).

### Tests and coverage added

- Mixed line-ending parsing and next-round confirmation coverage ([#635](https://github.com/Scorp1o117/plinth/pull/635)).
- Fixed BYOK vector and display coverage over isolated in-memory TLS fixtures ([#636](https://github.com/Scorp1o117/plinth/pull/636)).
- Host-side round-two receipt rejection and recovery coverage ([#637](https://github.com/Scorp1o117/plinth/pull/637)).
- Selected two-round reply coverage over isolated loopback TLS ([#641](https://github.com/Scorp1o117/plinth/pull/641)).

### Scope, verification limits and known limits

- This release freeze contains only the ten changes in **#635–#644** and targets **v0.2.3**. **#650 and later unmerged work are not included.**
- The Windows CI focused BYOK list for #643 passed **47/47**, with UI Node tests passing **1063** on Windows and **1056** on Linux at that time; #644 changed only `docs/byok-chat-guide.md`, so its focused BYOK step was filtered out (skipped). The isolated v0.2.3 candidate was separately tested on the workstation: Windows BYOK **47/47** passed with 0 ignored; this is not CI for the release commit.
- The tests use synthetic credentials, temporary test data, in-memory TLS identities and test-only `127.0.0.1` loopback. No real Windows user profile, system credential store, system trust store, production service or external network was used.
- Real native desktop window interaction, real model runs, and real external HTTPS/provider calls were **not verified** for this candidate, and this does not claim that the complete multi-round flow has been verified.
- Packaging, signing, publication, and end-to-end update verification are outside this release-notes candidate.

## 中文

### 用户变化

- 纳入 BYOK 聊天指南（`docs/byok-chat-guide.md`），并在英文与中文 README 表格中增加入口链接（[#638](https://github.com/Scorp1o117/plinth/pull/638)）。指南中“选入上一轮问答”章节明确标注为**尚未发布，仅作预览**：这些预览控件不属于本版交付范围。
- BYOK 配置对话框在已保存配置存在时保留持久的草稿丢失警告，并在移除确认提示中包含该警告。补充中英文文案（[#639](https://github.com/Scorp1o117/plinth/pull/639)）及针对真实对话框的静态标记检查（[#640](https://github.com/Scorp1o117/plinth/pull/640)）。
- 空字符串或仅含空白的 BYOK 回复现在按失败回合处理，不再作为成功回复或已完成轮次（[#643](https://github.com/Scorp1o117/plinth/pull/643)）。该空白回复处理自 **v0.2.3** 起生效。它不会自动重试；手动重发可能重复发送请求或重复计费，请先核对服务商记录。指南中英文两部分均写明 v0.2.3 的版本边界。
- 指南说明保存或移除外发 BYOK 配置可能在操作完成前清除未发出的外发预览草稿，即使保存或移除失败（[#642](https://github.com/Scorp1o117/plinth/pull/642)），并澄清空白回复与多轮失败提示（[#644](https://github.com/Scorp1o117/plinth/pull/644)）。

### 新增测试与覆盖

- 混合换行解析与下一轮确认覆盖（[#635](https://github.com/Scorp1o117/plinth/pull/635)）。
- 基于隔离内存 TLS 夹具的固定 BYOK 向量与显示覆盖（[#636](https://github.com/Scorp1o117/plinth/pull/636)）。
- 宿主侧第二轮回执拒绝与恢复覆盖（[#637](https://github.com/Scorp1o117/plinth/pull/637)）。
- 基于隔离回环 TLS 的选中两轮回复覆盖（[#641](https://github.com/Scorp1o117/plinth/pull/641)）。

### 范围、验证局限与已知限制

- 本发布冻结仅包含 **#635–#644** 十项改动，目标版本为 **v0.2.3**。**不包含 #650 及之后未合并的改动。**
- #643 的 Windows CI 专项 BYOK 精确列表通过 **47/47**，当时的 UI Node 测试为 Windows **1063** 项、Linux **1056** 项；#644 仅修改 `docs/byok-chat-guide.md`，其专项 BYOK 步骤被过滤（跳过）。隔离的 v0.2.3 候选在工作站另行实测 Windows BYOK **47/47**，无忽略；这不是发布提交的 CI。
- 测试仅使用合成凭据、临时测试数据、内存 TLS 身份和测试专用 `127.0.0.1` 回环。未接触真实 Windows 用户配置、系统凭据库、系统信任库、生产服务或外网。
- 本候选**未验证**真实原生桌面窗口交互、真实模型运行，也未验证真实外部 HTTPS/服务商调用；不声称完整多轮流程已经验证。
- 打包、签名、发布与端到端升级验证不在本发布说明候选范围内。
