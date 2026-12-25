# Plinth 0.2.3 — release notes

## English

### User-facing changes

**Starting models**

- **Strata models start from Studio again.** Since 0.2.0, a normal start could pick up a saved Strata or NInfer instance that Plinth has no way to launch, and then fail. Studio and Prepare now start the model directly, as before. Starting such a saved instance from the instance list still isn't possible; it now says so and points you to Studio. Your saved instances are not changed ([#660](https://github.com/Scorp1o117/plinth/pull/660), for issue [#653](https://github.com/Scorp1o117/plinth/issues/653)).
- **A CUDA llama.cpp build that can't see your graphics card now tells you.** Plinth reads the CUDA version from the build itself, and when the build lists no CUDA device it says which runtime files are expected and that the model is probably running on the CPU. It is a notice only: Plinth doesn't block the start, switch builds or install anything ([#661](https://github.com/Scorp1o117/plinth/pull/661)).

**Chat**

- **Nothing is sent while an attachment is still being read.** Send, Enter and the example shortcut wait until every file is ready, and you press Send again yourself. A file that fails to read stays visible with its reason until you remove it. A late read no longer puts files you already sent back in the box ([#658](https://github.com/Scorp1o117/plinth/pull/658)).
- If a message is refused, its words return to the box only when you haven't changed anything since ([#658](https://github.com/Scorp1o117/plinth/pull/658)).
- The "Longest answer" hint in chat settings is no longer cut off ([#655](https://github.com/Scorp1o117/plinth/pull/655)).

**Model library**

- **Models that were already checked are not checked again when you add a new one.** A file with no saved result is still read in full once ([#659](https://github.com/Scorp1o117/plinth/pull/659), for issue [#652](https://github.com/Scorp1o117/plinth/issues/652)).

**Bring your own key (BYOK) chat**

- An empty reply now counts as a failed turn, not a finished one. It is never resent automatically. A manual resend may send or charge twice, so check your provider's records first ([#643](https://github.com/Scorp1o117/plinth/pull/643)).
- The profile dialog warns that saving or removing a profile can clear a draft you haven't sent ([#639](https://github.com/Scorp1o117/plinth/pull/639), [#640](https://github.com/Scorp1o117/plinth/pull/640), [#642](https://github.com/Scorp1o117/plinth/pull/642)).
- There is a BYOK chat guide in English and Chinese ([#638](https://github.com/Scorp1o117/plinth/pull/638), [#644](https://github.com/Scorp1o117/plinth/pull/644)). Its section on including the previous round describes a preview that is not part of this release.

### Tests, website and docs

- More BYOK tests: line endings, fixed samples, second-round receipts and replies ([#635](https://github.com/Scorp1o117/plinth/pull/635), [#636](https://github.com/Scorp1o117/plinth/pull/636), [#637](https://github.com/Scorp1o117/plinth/pull/637), [#641](https://github.com/Scorp1o117/plinth/pull/641)).
- The website was rebuilt, and the README is now a home page in five languages ([#654](https://github.com/Scorp1o117/plinth/pull/654), [#656](https://github.com/Scorp1o117/plinth/pull/656)). These don't change the app.

### Scope and known limits

- This release contains [#635](https://github.com/Scorp1o117/plinth/pull/635)–[#644](https://github.com/Scorp1o117/plinth/pull/644), [#654](https://github.com/Scorp1o117/plinth/pull/654)–[#656](https://github.com/Scorp1o117/plinth/pull/656) and [#658](https://github.com/Scorp1o117/plinth/pull/658)–[#661](https://github.com/Scorp1o117/plinth/pull/661). Multi-round BYOK chat ([#650](https://github.com/Scorp1o117/plinth/pull/650)) is not included.
- The automated tests for these fixes use made-up files and test servers. They do not open the real app window, start a real Strata model, add missing CUDA runtime files to a real build, or call a real provider.

## 中文

### 用户变化

**启动模型**

- **Strata 模型又能从工作台正常启动了。** 从 0.2.0 起，普通启动可能会选中一个已保存的 Strata 或 NInfer 实例，而 Plinth 没有办法启动这类实例，于是报错。现在工作台和准备页会像以前一样直接启动模型。从实例列表启动这类已保存的实例仍然不行，但会说明原因，并引导你去工作台。已保存的实例不会被改动（[#660](https://github.com/Scorp1o117/plinth/pull/660)，对应反馈 [#653](https://github.com/Scorp1o117/plinth/issues/653)）。
- **CUDA 版 llama.cpp 找不到显卡时会告诉你。** Plinth 会从构建文件里读出真实的 CUDA 版本。如果这个构建没有列出任何 CUDA 设备，就提示缺哪些运行库，以及模型很可能正在用 CPU 运行。这只是提示：Plinth 不会阻止启动、切换构建或自动安装任何东西（[#661](https://github.com/Scorp1o117/plinth/pull/661)）。

**聊天**

- **附件还没读完时，不会发出任何内容。** 发送按钮、回车和示例快捷入口都会等所有文件读完，然后由你重新点发送。读取失败的文件会留在原处并写明原因，直到你移除它。读得慢的文件也不会再把已经发出的附件放回输入框（[#658](https://github.com/Scorp1o117/plinth/pull/658)）。
- 消息被拒绝时，只有在你之后没有改动过的情况下，原文才会回到输入框（[#658](https://github.com/Scorp1o117/plinth/pull/658)）。
- 聊天设置里“最长回答”的英文提示不再被截断（[#655](https://github.com/Scorp1o117/plinth/pull/655)）。

**模型库**

- **添加新模型时，已经校验过的旧模型不再重复校验。** 没有保存过校验结果的文件，仍会完整读取一次（[#659](https://github.com/Scorp1o117/plinth/pull/659)，对应反馈 [#652](https://github.com/Scorp1o117/plinth/issues/652)）。

**自带密钥（BYOK）聊天**

- 空白回复现在算作失败，不再当成已完成的一轮。它不会自动重发；手动重发可能重复发送或重复计费，请先核对服务商的记录（[#643](https://github.com/Scorp1o117/plinth/pull/643)）。
- 配置对话框会提醒：保存或移除配置可能清除还没发出的草稿（[#639](https://github.com/Scorp1o117/plinth/pull/639)、[#640](https://github.com/Scorp1o117/plinth/pull/640)、[#642](https://github.com/Scorp1o117/plinth/pull/642)）。
- 新增中英文 BYOK 聊天指南（[#638](https://github.com/Scorp1o117/plinth/pull/638)、[#644](https://github.com/Scorp1o117/plinth/pull/644)）。其中“选入上一轮问答”一节介绍的是预览功能，不在本版内。

### 测试、官网和文档

- 补充 BYOK 测试：换行、固定样本、第二轮回执和回复（[#635](https://github.com/Scorp1o117/plinth/pull/635)、[#636](https://github.com/Scorp1o117/plinth/pull/636)、[#637](https://github.com/Scorp1o117/plinth/pull/637)、[#641](https://github.com/Scorp1o117/plinth/pull/641)）。
- 官网重新制作，README 改为五种语言的主页（[#654](https://github.com/Scorp1o117/plinth/pull/654)、[#656](https://github.com/Scorp1o117/plinth/pull/656)）。这两项不影响软件本身。

### 范围与已知限制

- 本版包含 [#635](https://github.com/Scorp1o117/plinth/pull/635)–[#644](https://github.com/Scorp1o117/plinth/pull/644)、[#654](https://github.com/Scorp1o117/plinth/pull/654)–[#656](https://github.com/Scorp1o117/plinth/pull/656) 和 [#658](https://github.com/Scorp1o117/plinth/pull/658)–[#661](https://github.com/Scorp1o117/plinth/pull/661)。不含多轮 BYOK 聊天（[#650](https://github.com/Scorp1o117/plinth/pull/650)）。
- 这些修复的自动测试使用合成文件和测试服务器，没有打开真实的软件窗口、启动真实的 Strata 模型、给真实构建补齐 CUDA 运行库，也没有调用真实的服务商。
