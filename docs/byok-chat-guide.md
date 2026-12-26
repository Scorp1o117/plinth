# Chatting with your own API key in Plinth / 在 Plinth 中用自带 API 密钥聊天

[English](#english) · [中文](#中文)

---

## English

> **Read this first:** use this guide together with the version installed on your PC and the official release notes. Sections marked “**Not yet released**” are previews of work in progress: follow them only if the official notes or your installed app confirm that the feature is included; otherwise do not use that section. Do not treat the development mainline as a released version.
>
> This guide explains how to use the feature and contains no API-key example. Enter your key only in the key field; never put it in message text, a screenshot, or a log.

### 1. What this feature does

- It is for the installed Windows desktop version of Plinth. If the app says no usable system credential store is available, or that the key cannot be saved, do not fall back to saving it in a plaintext file.
- Plinth stores **one** profile: the service address, model ID, and API key are saved together in Windows Credential Manager. Saving again replaces the old profile. The saved key is never shown again; to replace it, enter the full key again.
- **Saving and checking the target are offline operations**: they do not contact the service, do not use your provider quota, and do not switch your local model. A BYOK message request to your provider is sent only after you choose Send in the Windows confirmation dialog. Other app features can use the network independently: the first-run welcome check and a manual network check in Settings contact model, engine, and update sources; they do not send your BYOK message or use your provider account.
- External content is separate from your local conversations: local chat history, attachments, ordinary system messages, and the composer draft are not sent automatically. The one exception is when you explicitly choose **Preview this summary with BYOK** to put that summary into the external message box.
- **Local Chat, Return, and Clear conversation:** **Return to local chat** preserves your local Chat history, local composer draft, and attachments staged in local Chat; save any unsent external-preview text you still need before leaving, because an ordinary external preview is ended. **Clear conversation** appears only in local Chat and is enabled only when local history is non-empty; it clears only the current local conversation shown on this page and the local composer draft, and removes attachments staged in this page — it does not delete the original attachment files. It only requests cancellation of any pending local reply and does not guarantee success. It does not delete the saved BYOK profile or replace Return to local chat.
- **Local Chat attachments and refused sends:** While an attachment is still being read, **Send** is unavailable and nothing is sent; wait for reading to finish, then manually click **Send** again. Finishing a read never sends automatically. A failed read stays visible with its reason and blocks sending until you remove that row; it is not retried automatically, and removal does not delete the original file. After an ordinary local send is refused and its composer and staged attachments were cleared, Plinth restores the text once only if you have not since edited the draft, changed attachments, or left a text composition open; otherwise your current draft and attachments stay. A refused history retry never overwrites your current draft or attachments.
- A confirmed request is a real model call and **may use your provider quota or cost you money**.

### 2. First time: the shortest path

1. Open **Settings**, go to **Network and downloads**, and choose **Manage profile** on the “Bring your own API key” card.
2. Fill in three fields and choose **Save profile**:
   - **Service base URL**: the API base given by your provider, not a full `.../chat/completions` address. Do not include a user name, password, query string, the part after `#`, spaces, or `.` / `..` path segments (including encoded forms such as `%2E`). An actual send needs `https://`; an `http://` address can be saved but cannot send.
   - **Model ID**: the complete name your provider gives.
   - **API key**: enter it only in the key field. Never put it in the URL or model ID.
3. On success the dialog closes and shows “Saved”. **Saved only means it is stored on this PC**: it does not test whether the service is reachable, the key is accepted, or the model exists.
4. In the left navigation open **Chat**, then choose **Preview BYOK target** in the “Local chat” area. This button is disabled while local Chat is busy sending a message, waiting for its reply, or making a summary; wait for that local activity to finish.
5. If verification succeeds, the page shows the model ID and target address; make sure they match your provider's documentation. If the address uses `http://`, the page still shows the model and target address with an HTTPS-required notice, but no message box or **Review before sending** button; go back to Settings and save an `https://` address.
6. If the external message box already contains an unsent draft you still need to keep, first save a safe copy for yourself somewhere outside the box, then replace it with this test's short message (Plinth does not back up overwritten text for recovery). Under **One message for this service**, write a short test message (replace any existing text in that box; for this test do not use **Preview this summary with BYOK** and, if shown, leave **Include previous round in this preview** unticked — only the current text is sent by default, without a previous round, summary, attachments, or local composer draft). **Do not include passwords, keys, or other sensitive content** — this text is sent verbatim to the third-party service. If your installed version shows **Preview this round**, choose it and check that the preview contains only this short test message; then choose **Review before sending**.
7. In the Windows dialog that opens, scroll to the end, check the address, model, and text, then choose **发送 / Send** (Send). The attempt succeeded only when the page shows a reply for this turn only together with a normal assistant reply.

### 3. Common situations while saving a profile

- **The address or model is reported as a problem:** correct it, **re-enter the full key**, and save again (the key field is cleared as soon as you submit).
- **The profile exceeds the Windows credential size limit:** nothing was saved. Check the address and model ID for extra text, then enter the full key again and save.
- **No usable system credential store is available:** the key cannot be saved in this environment; do not fall back to a plaintext file.
- **Plinth cannot confirm the credential state or says the profile changed:** a write may have taken effect even though reading it back was not confirmed. Close and reopen the dialog to check, and confirm Windows Credential Manager is usable; do not submit repeatedly.
- **Removing the profile:** choosing **Remove** opens a confirmation; after you confirm, the profile and key are removed from this PC's credential manager and conversations are kept. If removal fails, close, reopen, and check rather than assuming it is gone.
- Once a save is submitted or a removal is confirmed, it may clear an unsent external preview draft, even if the save or removal fails; keep anything you need first. Your local chat draft stays here. It also invalidates an open external preview, so finish or cancel a waiting confirmation first.
- After you replace a saved profile, the previous check no longer applies. Saving does not automatically check the new target. Return to Chat and select **Preview BYOK target** in local Chat or **Check again** if the external preview is still open. Once the check passes, verify the displayed address and model ID against the new profile.

### 4. Checking the target offline

- Choosing **Preview BYOK target** only reads the saved profile on this PC and checks the address rules. **It is not an online test** and cannot prove the service is reachable, the key is valid, or the model exists. It also does not require a local model to be running. The **Capabilities** panel on the local Chat page (Text / Images and the text-only attachment hint) describes only the running local model and its attachment support; the BYOK preview does not show that panel, and those local badges or hints are not a check, promise, or limit for the saved BYOK profile or service. Changing or stopping the local model does not change the saved BYOK target.
- If you see “No profile saved”: save one as in section 2, then choose **Check again**.
- If you see “Correct the address in Settings → Network”: fix and save it in **Settings → Network and downloads → Bring your own API key**, then choose **Check again**.
- If you see “Could not verify this profile”: check Settings and whether Windows Credential Manager is usable, then choose **Check again**.
- **Check again** ends any earlier confirmation that is still waiting. For the same profile that still verifies, unsent text can be kept; if the profile changed or the check fails for a reason other than the system credential store being temporarily unavailable, the external draft is cleared. Do not choose it while the Windows confirmation dialog is open.
- If a local conversation has a collapsed summary card, **Preview this summary with BYOK** puts the summary into the external message box; this button is disabled while local Chat is busy sending a message, waiting for its reply, or making a summary, so wait for that local activity to finish. If another external draft already exists, Plinth first asks whether to **Keep external draft** or **Replace with summary**; your local input is unaffected, and nothing is sent automatically. If the external message box is empty but an earlier risk warning is still attached, Plinth instead explains that the box is empty and offers **Keep earlier warning** or **Replace warning with summary**; only after successful verification does the selected summary replace and clear that warning, without withdrawing any earlier request. If an earlier risk warning clears while that prompt is open, it becomes a pending summary-preview prompt with **Cancel** or **Continue to verify summary**; nothing is previewed or sent automatically, and your local chat draft stays here.

### 5. Confirming, cancelling, and retrying

1. Choosing **Review before sending** sends nothing yet. The button becomes **Cancel or stop waiting**, and a Windows confirmation dialog opens for the main Plinth window.
2. The dialog shows the target address, model ID, and full text (not the key), with a reminder to scroll to the end and that sending cannot be undone. Special characters are shown in an escaped form for checking (for example, a backslash is shown as `\\`, a double quote as `\"`, and an actual carriage return as `\r`); this display escaping does not change the message text sent. If you are unsure whether the escaped display matches what you entered, cancel and check the message box instead of choosing Send. The text is read-only; to change it, cancel, edit the message box, and choose **Review before sending** again.
3. In the dialog, **发送 / Send** starts disabled. It becomes selectable after you scroll to the very end while the dialog is fully visible. Finish checking and choose Send within 60 seconds of choosing **Review before sending**. If the confirmation times out or the profile changes in the meantime, this attempt is not sent; follow the page's prompt to check the target again.
4. Keep two situations apart:

| What you did | What happened | What to do next |
| --- | --- | --- |
| The page explicitly reports that the cancellation happened before the message was sent and that nothing went out (for example, after you choose **取消 / Cancel** or close the Windows dialog, or choose **Cancel or stop waiting** and the page reports that result) | Rely on that explicit message: this attempt was not sent; the text stays | Edit if needed, choose **Review before sending** again, and review and choose Send in the dialog again. |
| The page says the profile changed or the confirmation expired | This attempt was not sent | Choose **Check again**, then retry manually. |
| The page says waiting stopped, no usable reply after handoff, or the outcome is uncertain (whether the message was sent cannot be confirmed) | The service **may already have received it**; delivery cannot be ruled out | **Check the provider's usage or request records first**, and do not resend until you confirm it did not arrive. Once confirmed not received, check the text and profile, choose **Check again** if needed, then choose **Review before sending** and choose Send in the dialog again. |
| The page reports a preparation failure with nothing sent | Not sent | Fix the problem and retry manually; you still need to check the target and confirm in the dialog. |
| The page says **Not sent** after you choose **Review before sending**, before any Windows confirmation dialog opens | This attempt was not sent; no confirmation dialog opened; your text stays in the box | Check the message and target as shown on the page, then manually choose **Review before sending** again when ready; Plinth never retries automatically. If the same draft already carries a possible-send warning from an earlier attempt, that warning stays separate: this attempt did not send, but the earlier attempt may already have reached the service, so check the provider's records before any manual resend; cancelling this attempt does not withdraw the earlier request. |

- **Go by the page's explicit result, not by what you did not click or have not seen yet:** not clicking Send with the mouse (for example, using the keyboard instead) or not seeing a reply yet does not by itself mean the message was not sent. Rely on the result shown on the page, such as cancelled, not sent, uncertain outcome, or stopped waiting.
- **No automatic resend:** Plinth does not automatically retry, does not follow redirects, and does not switch to a backup address. Every retry is manual and needs fresh checking and confirmation.
- **This attempt and the previous one are separate:** this attempt not being sent does not mean the previous one was not sent either. Cancelling this attempt cannot withdraw a previous request. If the previous outcome is unclear, the provider may already have received the request and billed it; check the provider's request or usage records before resending.
- Stay on the BYOK page while waiting for an outcome. Returning to local Chat, choosing **Check again**, or saving/removing the profile ends the external preview and tries to cancel what is still waiting — but a request you confirmed cannot be recalled, and leaving the page does not mean the message was not sent. Reopening the preview for the same profile does not resend the request or renew your confirmation. If the previous outcome is uncertain, check with the provider first. The request may already have been billed, and resending could incur a second charge. Only consider resending if the provider confirms it did not receive the request. If you decide to resend after the preview verifies the target, choose **Review before sending**, then select **发送 / Send** in the confirmation dialog.
- **Possible duplicate charges:** once a request has been handed off for sending (for example, after you choose **发送** in the Windows dialog), the provider may have received and billed it even if the page shows no reply or you later stop waiting. **Cancelling this attempt does not withdraw an earlier request whose outcome was uncertain.** If an earlier attempt was uncertain, check the provider's records to confirm it did not arrive before deciding whether to resend manually, so you avoid a duplicate request or charge.
- The client on this PC does not use a system proxy. If the service is reachable only through a proxy, the request may fail; treat that as a case where the service may already have received it and whether it went out cannot be confirmed.
- The page shows a reply for this turn only when a valid assistant reply arrives. An empty or whitespace-only reply does not show a reply for this turn only, does not count as a new completed round, and enters the no usable reply / uncertain outcome case: the outcome is uncertain, and the service may already have received the request and may already have billed for it. This blank-reply handling is included starting with v0.2.3. It is not retried automatically; only after the provider confirms it did not receive the request should you consider a manual retry, and then confirm again in a new Windows dialog. Malformed or oversized responses and service errors show only a fixed failure message, never the raw response or key. External replies are not written to local chat history or settings and are not kept after you leave or check the target again; copy them elsewhere if you want to keep them.

### 6. Charges and verification limits

- A confirmed request is a real model call and may use your provider quota or be billed at your provider's rates. Plinth does not supply credit, does not pay on your behalf, and does not cover duplicate charges from retries; saving a profile and checking offline make no request. Actual billing follows your provider account and records.
- The profile and key are kept only in Windows Credential Manager; when that is unavailable, there is no plaintext-file fallback.
- **Verification limits:** this guide is based on the app's interface and help text and did not test any provider, certificate, or model reply over the network. The interface requiring HTTPS is a sending condition, not proof that a particular service has passed HTTPS verification or is guaranteed to work.

### 7. Not yet released: including the previous round

> **Not yet released — preview only:** the feature in this section is still in development and **is not a released feature**. Check your installed version and the official release notes; you will see the checkbox **Include previous round in this preview** and the button **Preview this round** only if the official notes or your app confirm that this feature of including the previous round is included. If your version has no such controls, do not follow this section.

- **Only the current text is sent by default:** unless you tick the box yourself, each message still contains only what is in the current message box; past rounds are not added automatically.
- **What can be included:** the checkbox appears only after one completed round on the same verified profile (after the page showed a reply for this turn only). Ticking it selects only the **immediately preceding completed round** — what you entered and the reply you received in that round. Earlier rounds are not included, and local chat history, attachments, ordinary system messages, and the local composer draft are never included.
- **One combined preview:** when the current message contains non-whitespace text and you tick the box, the preview area joins the previous question and reply with your current text into **one message** in a fixed order, and you can scroll through the full content. If the current message is empty or only whitespace, **Preview this round** stays disabled and ticking the box does not create a combined preview. The small headings are fixed English text in the app and do not change with the interface language; `round N` is the round after the previous one. Quotes, backslashes, blank lines, and line breaks in your text are preserved.
- **Line endings and display escapes:** the composed message keeps the previous reply's quotes, backslashes, and line endings, and that text is what is sent; the page preview and the Windows dialog display it differently. The page preview can show CRLF, a lone CR, and LF with the same visual line breaks. In the Windows dialog's escaped read-only copy, a literal backslash followed by `r` appears as `\\r` (two backslashes followed by r), whereas an actual carriage-return character (CR) appears as `\r`: a CRLF line ending adds a line break and shows `\r` at the end of the line before it, a lone CR does not add a line break, and only LF adds a line break in the dialog. If the escaped dialog text does not clearly match what you intend to send, cancel and inspect or edit the message box before trying again.
- **Length-truncation notice (unreleased preview, not a released feature):** the page shows a truncation notice only if your installed app includes this preview and the service marks a reply with the exact length-truncation finish reason. The truncation notice for the reply for this turn only does not require ticking **Include previous round in this preview** or selecting a previous round; it appears for the current reply itself and says: “The service marked this reply as truncated, so it may be incomplete. The text shown is exactly what was returned; nothing was continued automatically.” Plinth keeps and shows the returned partial text as-is and does not continue, complete, retry, or resend it automatically; a confirmed request is still a real model call and may already have used your quota or been charged. If you tick **Include previous round in this preview** for a previous reply that was marked truncated, the page shows: “The previous reply included in this preview was marked as truncated and may be incomplete. Nothing was continued automatically.” You must still check the combined preview before **Review before sending**; if the preview is not shown yet, choose **Preview this round** first. That notice is separate page wording and is not added to the combined message or to the text shown for confirmation and sent in the Windows dialog. Not every service or host provides this length marker: if no truncation notice appears, do not assume the reply is complete, and no notice does not guarantee completeness. This notice does not change the blank-reply rule: an empty or whitespace-only reply is still not shown as a reply for this turn only and does not count as a completed round; the existing cancellation, possible duplicate-charge, and verification-limits guidance still applies.
- **Preview again first:** with the box ticked, a non-empty current message, and no current preview, choosing **Review before sending** sends nothing and opens no confirmation dialog; instead, the page shows the reminder **Preview this round** in place on the page and leaves your text and any existing risk or status warning on the page. Choose **Preview this round** to view the full content, then choose **Review before sending**. If the current message is empty or only whitespace, **Preview this round** is disabled and choosing **Review before sending** does nothing, with no reminder.
- **Edit, then reconfirm:** editing the message text clears the previous **Preview this round** reminder and makes the shown preview disappear once the edit is committed (for IME composition input, when the composition ends); changing the profile or unticking the box also invalidates the shown preview. Choosing **Check again** also clears the previous-round tick and the shown preview, even when the same profile still verifies. If the check succeeds for the same profile, the last completed round remains available to select again: if you still want to include it, tick **Include previous round in this preview** again and check the new combined preview (choose **Preview this round** if the page asks you to preview instead of showing it); if the profile changed or the check fails, the earlier round is no longer available and you must complete a new round on a verified profile first. When you are not composing text, ticking the box on with a non-empty current message immediately builds a fresh combined preview, and unticking it removes the preview and makes the next attempt use only the current text; changing the tick during IME composition does not build a new preview or redraw the page — it updates the selection, clears any old preview and reminder, and after composition ends you must choose **Preview this round** again if the box is still ticked. With the previous round still ticked and no current preview, choosing **Review before sending** sends nothing and opens no confirmation dialog, and shows the in-place **Preview this round** reminder instead of staying silent. Choose **Preview this round** when the preview is absent, check the new full content, choose **Review before sending**, and check and choose **发送 / Send** again in the Windows dialog.
- **Clearing the tick affects only this attempt:** after you untick it, the next attempt sends only the current text and does not remember the old tick. If you want the previous round again later, tick the box again each time (and choose **Preview this round** again if the preview was cleared or the text changed).
- **Cancellation and uncertain outcomes:** distinguish the page’s explicit result for this attempt: treat this attempt as definitely not sent only when the page explicitly reports that it was cancelled before the message was sent and that nothing went out; not clicking Send with the mouse or not seeing a reply yet does not by itself prove that. If this external draft already has any earlier attempt with an uncertain outcome where the service may have received it (that warning stays with the draft even if you edit the text before retrying), and the page explicitly confirms that this new attempt was cancelled before handoff, the page adds a reminder to the effect that **this attempt did not send, but the earlier attempt may already have reached the service, so a manual resend may duplicate the message and may incur a duplicate charge — check the provider’s records first**. If stopping or cancelling this new attempt has an uncertain result instead, follow the page’s stopped or uncertain warning, which may say this attempt could also have been sent. **Cancelling this attempt does not withdraw that earlier uncertain request** or change whether it may have arrived. Retries remain manual: only after the provider confirms that nothing arrived should you consider resending; if that cannot be confirmed, do not resend. Distinguish a confirmed pre-handoff cancellation, where the page explicitly says this attempt was not sent, from an uncertain outcome where delivery cannot be ruled out. If you choose **Check again**, it clears the previous-round tick and preview: if the same profile still verifies and you still want to include the previous round, tick **Include previous round in this preview** again and generate and check a new combined preview (choose **Preview this round** if the page asks you to preview instead of showing it); if the profile changed or the check fails, the earlier round is cleared and cannot be selected until you complete a new round on a verified profile. Otherwise, inspect the preview that is still shown and valid. Then choose **Review before sending**, check the content, and confirm again in a new Windows dialog. Plinth does not resend automatically.
- **After a failed or uncertain attempt:** an empty or whitespace-only reply is not a new completed round; the page shows the no usable reply / uncertain outcome warning (the outcome is uncertain, and the service may already have received the request and may already have billed for it). Only after the provider confirms that nothing arrived should you consider a manual retry; if that cannot be confirmed, do not resend. Distinguish a confirmed pre-handoff cancellation, where the page explicitly says this attempt was not sent, from an uncertain outcome where delivery cannot be ruled out. If you had ticked the box and were showing a combined preview, the page keeps your draft, the previous-round tick, and that shown preview on the page; it does not resend automatically. If you choose **Check again**, re-tick **Include previous round in this preview** as needed and generate and check a new combined preview as described above; otherwise, inspect the preview that is still shown and valid (choose **Preview this round** to rebuild and check it if the preview is absent). Then choose **Review before sending**, check the content, and confirm again in a new Windows dialog.
- **How to tell whether this feature is present:** do not infer it from buttons or cards in Settings or Help (such as **Open Chat**, **Setup steps**, or a Bring your own API key card); those can appear regardless. After one completed round on the same verified profile (after the page showed a reply for this turn only), directly check whether the actual **Include previous round in this preview** checkbox and **Preview this round** button appear. If those controls do not appear, your version does not include this feature yet.

### 8. What this guide cannot verify

- The interface wording here is compiled from the app's interface text; actual layout, when messages appear, and error wording follow your installed desktop version.
- How the unreleased feature shows the combined text in the Windows dialog and how it reports errors have not been checked on a desktop build and may change before release; the preview and escaping notes above describe the current implementation, not a desktop-tested guarantee.

---

## 中文

> **先看这里**：本指南的页面说明以你已安装的版本和官方版本说明为准。标题带“**尚未发布**”的章节只是开发中的预览：只有官方说明或你安装的应用确认已包含该功能时才可照做，否则请勿按该章节操作；不要把开发主线当作正式发布版本。
>
> 指南只说明怎么操作，不包含任何 API 密钥示例。密钥只填进密钥输入框，不要写进聊天正文、截图或日志。

### 1. 它能做什么

- 适用于已安装的 Windows 桌面版 Plinth。如果应用提示没有可用的系统凭据库或无法保存密钥，请不要改用明文文件保存。
- Plinth 只保存**一组**配置：服务地址、模型 ID 和 API 密钥一起保存在 Windows 凭据管理器里。再次保存会替换旧配置；已保存的密钥不会显示出来，替换时需重新输入完整密钥。
- **保存和核对都是离线操作**：不会连接服务、不会消耗服务商额度，也不会切换你正在用的本地模型。只有你在 Windows 确认框中点“发送”，才会真正发出给服务商的 BYOK 消息请求。其他应用功能可能独立使用网络：首次启动欢迎检查以及设置中的手动网络检查会访问模型、引擎和更新来源，它们不会发送你的 BYOK 消息，也不会使用你的服务商账户。
- 外发内容和你本机的日常对话是分开的：不会自动发送本机聊天记录、附件、系统消息或输入框草稿。唯一例外是你主动点“用这份摘要预览自带 API”，把那段摘要放进外发输入框。
- **本地聊天、返回与清空对话**：点**返回本地聊天**会保留你的本地聊天历史、本地输入框草稿和本地聊天中暂存的附件；离开前请先自行保存仍需保留的外发预览草稿，因为普通外发预览会被结束。**清空对话**只在本地聊天页出现，且仅当本地历史非空时可点；它只清空本页当前显示的本地对话和本地输入草稿，并移除本页暂存的附件——不会删除附件原文件；它只会请求取消仍在进行的本地回复，不保证成功。它不会删除已保存的 BYOK 配置，也不等同于返回本地聊天。
- **本地聊天附件与发送被拒：** 附件仍在读取时，**发送**不可用且不会发出任何内容；请等读取完成，再手动再次点**发送**。读取完成不会自动发送。读取失败的附件行会保留并显示原因，直到你移除该行前都会阻止发送；它不会自动重试，移除也不会删除原文件。普通本地发送被拒且输入框与已暂存附件已被清空后，只有你此后没有编辑草稿、没有改动附件且当前没有正在进行的输入法组合输入，Plinth 才会一次性恢复原文；否则保留当前草稿和附件。历史重试被拒时，不会覆盖当前草稿或附件。
- 确认发送的请求是真实的模型请求，**可能消耗服务商额度或产生费用**。

### 2. 第一次使用：最短上手路径

1. 打开**设置**，进入**网络与下载**，在“自带 API 密钥”卡片里点**管理配置**。
2. 填写三项，然后点**保存配置**：
   - **服务地址**：填服务商提供的 API 基址，不是完整的 `.../chat/completions` 地址。地址里不要带用户名、密码、查询参数、`#` 后面那段、空格或 `.`、`..` 这类路径写法（包括 `%2E` 这类编码写法）。实际发送需要 `https://`；`http://` 可以保存，但不能发送。
   - **模型 ID**：按服务商给出的完整名称填写。
   - **API 密钥**：只填在密钥框里，不要拼进地址或模型 ID。
3. 保存成功后对话框会关闭并提示“已保存”。**这只表示配置已存到本机**：不会测试服务是否连得上、密钥是否有效或模型是否存在。
4. 在左侧进入**对话**，在“本地聊天”区域点**预览自带 API 目标**。本地聊天正在发送消息、等待回复或整理摘要时该按钮会禁用，请等这项本地操作结束。
5. 核对成功后会显示模型 ID 和目标地址，确认与服务商文档一致。如果地址是 `http://`，页面仍会显示模型和目标地址以及需要 HTTPS 的提示，但不会显示输入框和**核对后发送**按钮；请回设置改成 `https://` 再试。
6. 如果外发输入框里已有仍需保留的未发草稿，请先在输入框之外自行安全保存一份副本，再用本次测试的简短消息替换它（Plinth 不会备份被替换的文字供日后恢复）。在**本次发送的完整文本**里写一条简短测试消息（替换输入框里原有的文字；本次测试不要点“用这份摘要预览自带 API”，如显示复选框也不要勾选“在本次预览中选入上一轮问答”——默认只发当前正文，不会带入上一轮、摘要、附件或本地输入框草稿）。**不要写密码、密钥或其他敏感内容**（这段话会原样发给第三方服务）。如果已安装版本显示**预览本轮内容**，先点它，确认预览里只有这条简短测试消息；再点**核对后发送**。
7. 在弹出的 Windows 确认框中滚动到全文末尾，核对地址、模型和文字后点**发送 / Send**。页面出现**仅本次的回复**和正常的助手回复，才算这次发送成功。

### 3. 保存配置时的常见情况

- **地址或模型提示有问题**：按提示修改后，**重新输入完整密钥**再保存（密钥框在提交时已清空）。
- **提示超过 Windows 凭据大小上限**：本次没有保存。检查地址和模型 ID 是否混入了多余内容，再重新输入完整密钥保存。
- **提示没有可用的系统凭据库**：当前环境无法保存，不要改用明文文件。
- **提示无法确认凭据状态或配置已更改**：写入可能已经生效、只是读回没确认。请关闭对话框再重新打开核对，检查 Windows 凭据管理器是否可用；不要连续重复提交。
- **移除配置**：点**移除**后会出现确认框，确认后从本机凭据管理器移除配置和密钥，聊天记录保留。移除失败时也请关闭重开核对，不要直接认定已删除。
- 提交保存或确认移除后，可能清掉尚未发送的外发预览草稿，即使保存或移除失败也可能清掉；请先保留需要的内容。本地聊天草稿仍保留在本机。它也会让正在显示的外发预览失效，所以操作前请先处理或取消正在等待的确认。
- 替换已保存的配置后，旧核对结果不再适用，保存也不会自动核对新目标。回到对话页，在本地聊天中点**预览自带 API 目标**，若仍在外发预览中则点**重新核对**。核对通过后，请确认显示的地址和模型 ID 与新配置相符。

### 4. 离线核对目标

- 点**预览自带 API 目标**只检查本机已保存的配置和地址写法，**不是联网测试**，不能证明服务可达、密钥有效或模型存在。它也不需要本地模型正在运行。本地聊天页的**能力**栏（文本 / 图片输入以及只读文字的附件提示）只描述当前运行的本地模型及其附件能力；外发预览页不会显示这一栏，这些本地徽章或提示不是对已保存 BYOK 配置或外部服务能力的核对、承诺或限制。切换或停止本地模型不会改变已保存的 BYOK 目标。
- 看到“尚未保存配置”：按第 2 节保存后再点**重新核对**。
- 看到提示要求到“设置 → 网络”中修正地址：到**设置 → 网络与下载 → 自带 API 密钥**修改并重新保存，再点**重新核对**。
- 看到“未能核对配置”：检查设置和 Windows 凭据管理器是否可用，修正后再点**重新核对**。
- **重新核对**会结束之前还在等待的确认。同一配置仍核对成功时，尚未发出的文字可以保留；配置变了或核对失败（系统凭据库暂时不可用除外）时，外发草稿会被清除。Windows 确认框还开着时，不要点重新核对。
- 如果本地对话里有折叠的摘要卡片，可以点**用这份摘要预览自带 API**把摘要放进外发输入框；本地聊天正在发送消息、等待回复或整理摘要时该按钮会禁用，请等这项本地操作结束。已有另一份外发草稿时会先问你**保留外发草稿**还是**替换为摘要**；本地输入框的内容不受影响，也不会自动发送。如果外发输入框为空但仍带有此前风险提示，Plinth 会说明输入框为空，并提供**保留此前风险提示**或**用摘要替换并清除提示**；只有核对成功后才会用所选摘要替换并清除该提示，这不会撤销之前的请求。如果该提示打开期间此前的风险提示已解除，会改为待确认的摘要预览提示，提供**取消**或**继续核对摘要**；不会自动预览或发送，本地聊天草稿仍保留在本机。

### 5. 确认、取消与重试

1. 点**核对后发送**时还没有发出任何内容，按钮会变成**取消或停止等待**，随后打开属于 Plinth 主窗口的 Windows 确认框。
2. 确认框显示目标地址、模型 ID 和完整文字（不显示密钥），并提示要滚到末尾、发送后无法撤回。特殊字符会以转义形式显示供核对（例如反斜杠显示为 `\\`、双引号显示为 `\"`、实际回车符显示为 `\r`）；这里的显示转义不改变实际发送的消息文字。如果不确定转义后的显示是否对应你输入的内容，请先取消并检查输入框，不要直接点发送。文字是只读的；要修改请先取消，回到输入框改完再点**核对后发送**。
3. 确认框里的**发送 / Send**一开始不能点；把文字滚到最末尾并保持窗口完整可见后才可以点。请在点**核对后发送**后的 60 秒内完成核对并发送；超时或期间配置被改动，本次不会发出，按页面提示重新核对即可。
4. 请分清两种情况：

| 你做了什么 | 结果 | 接下来怎么做 |
| --- | --- | --- |
| 页面明确提示已在发出前取消、没有发出（例如在 Windows 确认框点**取消 / Cancel**或关闭确认框，或点**取消或停止等待**后得到该结果） | 以页面的明确结果为准：本次没有发出；文字保留 | 改好后重新点**核对后发送**，仍要重新核对并再次在确认框点发送。 |
| 页面提示配置已变更或确认已过期 | 本次未发出 | 点**重新核对**后再手动重试。 |
| 页面提示已停止等待、交接后未获得可用回复，或结果不确定、无法确认是否已发送 | 服务**可能已经收到**，无法确认未收到 | **先查服务商的使用记录或请求记录**，确认没到达前不要重发。确认没到达后，检查文字和配置，必要时点**重新核对**，再点**核对后发送**并重新在确认框点发送。 |
| 页面明确提示准备失败、没有发出 | 没有发出 | 修正后手动重试，仍需重新核对并在 Windows 确认框中点发送。 |
| 点**核对后发送**后、尚未打开 Windows 确认框时，页面提示**未发送** | 本次没有发出，也没有打开 Windows 确认框；文字仍保留在输入框 | 按页面显示检查文字和目标，准备好后手动再次点**核对后发送**；Plinth 不会自动重试。如果同一份草稿此前已有“可能已发送”的提示，该提示会单独保留：本次没有发出，但更早的尝试可能已到达服务，手动重发前请先查服务商记录；取消本次尝试不会撤回更早的请求。 |

- **按页面的明确结果判断，不要靠猜测**：没有用鼠标点发送（例如改用键盘操作），或只是暂时没看到回复，都不能据此认定消息没有发出。请以页面显示的取消、未发送、结果不确定或已停止等待等结果为准。
- **没有自动重发**：Plinth 不会自动重试、不跟随跳转、不会换备用地址。每次重试都由你手动发起，并重新核对和确认。
- **本次与上次是两回事**：本次未发送，不代表上次也没发送。取消本次请求无法撤回上次请求。若上次结果不明，服务商可能已收到请求并计费。重发前请先查服务商的请求或用量记录。
- 等待结果时请留在外发页面。返回本地聊天、重新核对、保存或移除配置都会结束外发预览并尝试取消还在等待的操作，但确认后的请求已经无法撤回，离开页面也不能把已经发出的请求变成没有发出。 重新打开同一配置的预览不会重发请求，也不会沿用之前的确认。若上次结果不确定，请先向服务商核实。上次请求可能已计费，重发可能导致重复计费。只有服务商确认未收到请求后，才考虑重发。若决定重发，请在预览通过目标检查后点**核对后发送**，再在确认框中点**发送 / Send**。
- **可能重复计费**：只要请求已经交给服务发出（例如在 Windows 确认框里点了**发送**），即使页面没显示回复、或你后来停止等待，服务商也可能已收到并计费。**本次取消只针对正在进行的这次确认，不会撤回更早一次结果不明的请求**；之前若有结果不明，先查服务商记录确认未到达，再决定是否手动重发，避免重复发送和重复扣费。
- 本机客户端不使用系统代理；如果服务只能通过代理访问，请求可能失败，请按服务可能已经收到、但无法确认是否发出的情况处理。
- 只有收到有效助手回复，页面才会显示**仅本次的回复**。空字符串或仅含空白的回复不会显示**仅本次的回复**，也不算新的已完成轮次，而会进入未获得可用回复、结果不确定的情形：结果不确定，服务可能已收到请求并可能已经计费。这一空白回复处理自 v0.2.3 起生效。它不会自动重试；只有服务商确认未收到该请求后，才可考虑手动重发，并需在新的 Windows 确认框中再次确认。格式错误、过长的响应或服务报错仍只显示固定的失败提示，不显示原始响应或密钥。外发回复不会写入本地聊天记录或设置，离开或重新核对后不再保留，需要留存请自行另存。

### 6. 费用与验证边界

- 确认后的请求是真实的模型调用，可能消耗你的服务商额度或按服务商价格计费。Plinth 不提供额度、不替你付费，也不承担重试产生的重复费用；保存配置和离线核对不会发起请求。实际计费以服务商账户和记录为准。
- 配置和密钥只保存在 Windows 凭据管理器；不支持时不会退回明文文件保存。
- **验证边界**：本指南依据应用界面和说明文案整理，未实际联网验证任何服务商、证书或模型回复。界面要求使用 HTTPS，这只是发送条件，不代表某个具体服务已经通过 HTTPS 验证或保证可用。

### 7. 尚未发布：选入上一轮问答

> **尚未发布预览**：本节描述的功能尚在开发中，**只作预览，不代表已发布**。是否可用请按你安装的版本和官方版本说明核对；只有当官方说明或你的应用已包含这项选入上一轮问答功能时，才看得到**在本次预览中选入上一轮问答**复选框和**预览本轮内容**按钮。若你的版本没有这些控件，请不要按本节操作。

- **默认只发当前正文**：不主动勾选时，每次仍然只把当前输入框里的文字作为一条消息发出，不会自动带上历史。
- **记录范围**：只有在同一份已核对配置上成功完成过一轮（页面显示了**仅本次的回复**）之后，才会出现**在本次预览中选入上一轮问答**复选框。勾选后只能带入**紧邻的上一轮**已完成问答（那一轮你输入的文字和收到的回复）；更早的轮次不会一起带入，本机的日常聊天记录、附件、系统消息和本地输入框草稿也不会带入。
- **合并成一段预览**：当前正文包含非空白文字时，勾选上一轮后，预览区会把上一轮问答和当前文字按固定顺序拼成**一条消息**，可以滚动查看完整内容。当前正文为空或只有空白时，**预览本轮内容**按钮保持禁用，勾选上一轮也不会生成合并预览。小标题是应用固定的英文，不随界面语言变化；其中 `round N` 的编号是上一轮之后的下一个轮次。文字里的引号、反斜杠、空行和换行都会原样保留。
- **换行与显示转义**：合并后的消息会保留上一轮回复里的引号、反斜杠和换行，发送时使用的也是这份文字内容；页面预览和 Windows 确认框的显示方式不同。页面预览里，CRLF、单独的回车（CR）和 LF 可能都显示成普通的换行。Windows 确认框显示的是只读的转义副本：原文里字面的反斜杠加 `r` 会显示成 `\\r`（两个反斜杠后接 r），而实际回车符（CR）会显示成 `\r`（一个反斜杠后接 r）；CRLF 会另起一行，并在此行末尾显示 `\r`，单独的 CR 不会另起一行，只有 LF 会在确认框里另起一行。如果确认框里的转义文字让你无法确定实际会发送什么，请先取消，检查或修改输入框后再重试。
- **长度截断提示（尚未发布预览，不代表已发布功能）**：只有你安装的应用包含这项预览功能、且服务用精确的长度截断结束原因标记该回复时，页面才会显示截断提示。本次回复的截断提示无需勾选**在本次预览中选入上一轮问答**或选入上一轮，会直接显示：“服务已标记此回复被截断，内容可能不完整。以上文本按返回原文显示，未自动续写。” Plinth 会按返回原文保留并显示这段部分内容，不会自动续写、补全、重试或重发；确认后的请求仍是真实模型调用，可能已经消耗额度或被计费。若你为已被标记截断的上一轮回复勾选**在本次预览中选入上一轮问答**，页面会提示：“本次预览选入的上一轮回复已被标记为截断，内容可能不完整；未自动续写。”你仍须在发送前核对合并预览；若预览尚未显示，先点**预览本轮内容**，核对后再点**核对后发送**。该提示是单独的页面文案，不会加入合并消息，也不会进入 Windows 确认框显示或实际发送的文本。并非每个服务或宿主都会提供这个长度标记：没有出现截断提示时，不要据此认定回复完整，无提示并不保证内容完整。此提示不改变空白回复规则：空字符串或仅含空白的回复仍不会显示为**仅本次的回复**，也不算新的已完成轮次；原有的取消、可能重复计费与验证边界说明继续适用。
- **必须重新预览**：勾选后，如果当前正文非空但还没有为当前文字生成预览，直接点**核对后发送**不会发出消息，也不会弹出确认框；页面会在原处显示**预览本轮内容**提示，并保留当前文字及已有的风险或状态提示。请先点**预览本轮内容**查看完整内容，再点**核对后发送**。当前正文为空或只有空白时，**预览本轮内容**按钮禁用，点**核对后发送**也不会产生任何反应或提示。
- **编辑后重新确认**：修改正文提交后会清除之前的**预览本轮内容**提示，并使已显示的预览消失（使用输入法组合输入时，在组合结束后提交）；更换配置或取消勾选也会让已显示的预览失效。点**重新核对**也会清除上一轮勾选和已显示的预览，即使同一配置仍核对成功也一样。若同一配置重新核对成功，上一轮已完成问答仍可选：如仍想带入，请重新勾选**在本次预览中选入上一轮问答**并核对新的合并预览（页面提示需要预览而不是直接显示时，点**预览本轮内容**）；若配置已变或重新核对失败，之前那轮不再可用，需先在已核对配置上重新完成一轮。未在组字时，当前正文非空的情况下从取消勾选改为勾选会立即生成新的合并预览，取消勾选则移除预览并让下一次只使用当前正文；组字过程中改变勾选不会生成新预览或重绘页面，只会更新选择并清除旧预览和提示，组合结束后如果仍勾选着上一轮，必须重新点**预览本轮内容**。如果此时仍勾选着上一轮且没有当前预览，直接点**核对后发送**不会发出消息，也不会弹出确认框，页面会在原处显示**预览本轮内容**提示，而不是毫无反应。预览不在时，请点**预览本轮内容**查看新的完整内容，再点**核对后发送**，并在 Windows 确认框中再次核对、点**发送 / Send**。
- **清除选择只影响这一次**：取消勾选后，下一次默认只发当前正文，不会记住上次的勾选；以后想再带上上一轮，请每次重新勾选（预览被清除或文字改过时还要重新点**预览本轮内容**）。
- **取消与结果不确定**：请按页面显示的本次结果区分：只有页面明确提示本次已在发出前取消并且没有发出时，才可认定本次没有发出；不要因为没用鼠标点发送或暂时没看到回复就认为未发送。若这份外发草稿此前已有任何一次结果不明、服务可能已收到的尝试（即使你之后修改了文字，该风险提示仍会随草稿保留），而页面又明确确认本次新尝试在交接前已取消，页面会额外提醒：**本次尝试没有发出，但更早那次尝试服务可能已收到，手动重发可能重复发送并可能重复计费，请先查服务记录**。如果停止或取消本次尝试得到的是结果不明，则按页面显示的已停止或结果不确定警告处理，它可能表示本次尝试也可能已经发出。**本次取消不会撤回之前那次结果不明的请求**，也不会改变它是否可能已到达。重试仍要由你手动发起：只有服务商确认之前那次尝试没有到达后，才可考虑手动重发；无法确认时不要重发。请区分页面明确确认本次已在发出前取消且没有发出的情况，与本次结果不确定、可能已发出的情况。若点**重新核对**，它会清除上一轮勾选和预览：同一配置仍核对成功且你仍想带入上一轮时，请重新勾选**在本次预览中选入上一轮问答**并生成、核对新的合并预览（页面提示需要预览而不是直接显示时，点**预览本轮内容**）；若配置已变或重新核对失败，之前那轮已被清除，需先在已核对配置上重新完成一轮才能再选。否则请检查仍在显示且仍然有效的预览。之后点**核对后发送**，核对内容并在新的 Windows 确认框中再次确认；Plinth 不会自动重发。
- **失败或结果不确定后：** 空字符串或仅含空白的回复不算新的已完成轮次；页面会显示未获得可用回复、结果不确定的警告（结果不确定，服务可能已收到请求并可能已经计费）。只有服务商确认之前那次尝试没有到达后，才可考虑手动重发；无法确认时不要重发。请区分页面明确确认本次已在发出前取消且没有发出的情况，与本次结果不确定、可能已发出的情况。如果你此前已勾选并显示了合并预览，页面会保留当前草稿、上一轮勾选和这份已显示的预览，不会自动重发。若点**重新核对**，请按上文按需重新勾选并生成、核对新的合并预览；否则请检查仍在显示且仍然有效的预览（预览不在时可点**预览本轮内容**重新生成并核对）。随后点**核对后发送**，核对内容并在新的 Windows 确认框中再次确认。
- **如何判断此功能是否存在**：不要从设置或帮助页的按钮或卡片（例如**打开聊天**、**使用步骤**或自带 API 密钥说明卡片）推断；这些入口可能单独出现。请先在同一份已核对配置上成功完成一轮（页面显示**仅本次的回复**）后，直接观察页面是否实际出现**在本次预览中选入上一轮问答**复选框和**预览本轮内容**按钮；若没有这些控件，说明你的版本尚未包含该功能。

### 8. 无从核实的部分

- 指南中的界面文字整理自应用界面文案；实际外观、提示出现的时机和错误提示以你安装的桌面版为准。
- 尚未发布功能在 Windows 确认框里如何显示合并后的文字、出错时如何提示，未在桌面版实测，发布前可能调整；上文的预览和转义显示说明描述的是当前实现，并非桌面实测保证。
