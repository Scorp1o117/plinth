# Plinth maintenance cadence / 维护节奏

[English](#english) · [中文](#中文)

---

## English

Confirmed by the maintainer on 2026-12-17; these rules apply to this project only. Repository protections and
existing approval requirements remain in force. This document records process only; it does not change product
behavior, release scripts, or version numbers.

### Risk levels and review

Classify each change by its highest risk.

- **Low risk:** documentation, copy, tests, CI configuration, and patch and minor version updates to dependencies.
  These may merge after CI passes. Ordinary code patches are classified by their content.
- **Normal:** single-module fixes or small features with tests. These require CI plus one independent review by
  someone other than the author.
- **High risk:** engine startup or parameters, the gateway, updates or signing, deleting or moving user files,
  migrations, and cross-crate refactoring. These require CI, a dual review by Codex and Devin, and relevant validation
  on real machines.
- **Major dependency versions:** in addition to the level above, check official upstream changes and actual
  compatibility.

Repository protections remain in force at all times. Major architecture changes, changing the engine or the default
model, major-version releases, any spending (not limited to paid features), or deviations from the project's core
principles require a separate decision.

### Merge readiness, issues and pull requests

- Check for duplicates first. Each issue has one assignee at a time; when work starts, mark it in progress (处理中)
  and name the assignee.
- Give a first response within 24 hours. Take over unadopted patches; if no one takes over a patch within 24 hours
  after delivery, the maintainer proactively takes it over.
- Protect original branches and user data. Resolve PR conflicts within 24 hours, from oldest to newest. If another
  person's branch cannot be changed safely, preserve the evidence and use an alternative pull request; force-pushing is
  forbidden.
- For true duplicates, keep the primary thread, link to it, then close the others; for duplicate pull requests, explain
  the replacement relationship before closing them.
- For a fix that ships in a release, reply on release day with the version, a link, and how to reopen the issue, then
  close it.
- Close an issue for missing user information only when it is genuinely waiting for necessary information from the
  user and there has been no reply for 7 days; explain how it can be reopened. Unresolved independent issues remain
  tracked.
- Once a pull request meets the required conditions, mark it `ready-to-merge` or record a valid approval on GitHub,
  and merge it within 2 hours. When the head changes, re-check it; remove the label or approval if it is no longer
  valid.

### Release cadence

- Freeze candidates every day at 12:00 and 21:00 Hong Kong time from the duty mainline. A missed slot moves to the
  next slot; a widespread serious failure may add an extra slot.
- Use a single release line. An existing locked baseline does not roll forward.
- Grade the whole batch by its highest impact. Compatible revisions still require maintainer confirmation. Releases
  are published under the release coordinator's control. Workstation-isolated builds, signing, signature
  verification, and artifact checks are not waived. The target is to publish within 15 minutes after packaging.
- Automatic deletion, conversion, or eviction of user files is prohibited.
- A one-click workflow for signing, signature verification, and artifact checks is an optimization goal and must not
  be described as already implemented.

### Daily checks

Check every day:

- issues closed minus newly opened issues;
- pull requests that have met the required conditions for more than 24 hours without being merged, and conflicts that
  remain unhandled for more than 24 hours; both metrics have a target of 0.
- whether scheduled shifts were executed.

## 中文

2026-12-17 经维护者确认，仅适用于本项目。仓库保护和现有审批要求始终有效。本文只记录流程，不改产品行为、发布脚本或版本号。

### 风险等级与审查

每项变更按最高风险定级。

- **低风险：** 文档、文案、测试、CI 配置，以及依赖的补丁版本和小版本升级。CI 通过后可合入。普通代码补丁按内容定级。
- **普通：** 带测试的单模块修复或小功能。需要 CI 加一次非作者独立审查。
- **高风险：** 引擎启动或参数、网关、更新或签名、删除或移动用户文件、迁移、跨 crate 重构。需要 CI、Codex 与 Devin 双审及相关实机验证。
- **依赖大版本：** 在上述定级之外，另核官方变更与实际兼容性。

仓库保护始终有效。架构大改、更换引擎或默认模型、大版本发布、任何花费（不限于付费功能）或偏离核心原则，须另行决策。

### 合入就绪、Issue 与 Pull Request

- 先查重。每个 Issue 同时只有一位负责人；开工时标明「处理中」并写明负责人。
- 24 小时内首回。接手无人采纳的补丁；补丁交付后 24 小时内无人接手，由维护者主动接管。
- 保护原分支和用户数据。PR 冲突在 24 小时内从旧到新处理。无法安全修改他人分支时，保留证据并走替代 PR；禁止强推。
- 真重复保留主帖，给出链接后关闭其余条目；重复 PR 说明替代关系后关闭。
- 修复随版本发布时，在发版当天回复版本、链接和重开方式，然后关单。
- 仅在确实等待用户提供必要信息且 7 天未回复时，说明可重开并关闭；未解决的独立问题继续跟踪。
- 满足所需条件后，在 GitHub 标明 `ready-to-merge` 或记录有效批准，并在 2 小时内合入。换头后重新核对；失效时移除标记或批准。

### 发布节奏

- 每天香港时间 12:00、21:00 从当班主线冻结候选；错过顺延，广泛严重故障可加班次。
- 单一发布线，已有锁定基线不滚动。
- 按整批影响定级。兼容修订仍须维护者确认，由发布协调方受控发布。工作站隔离构建、签名、验签和制品核对不减免。目标是打包后 15 分钟内上线。
- 禁止自动删除、转换或驱逐用户文件。
- 签名、验签及制品核对的一键流程是优化目标，不得说已实现。

### 每日核对

每天核对：

- Issue 关闭数减新增数；
- 满足条件超过 24 小时未合入的 PR，以及超过 24 小时未处理的冲突；两项指标目标均为 0。
- 班次执行情况。
