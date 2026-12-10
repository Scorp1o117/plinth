# Plinth 0.1.7 release notes (draft — not yet released)

[English](#english) · [中文](#中文)

---

## English

### ModelScope is a real download source (#80, second stage)

0.1.6 shipped the copy-download-links action only. This version makes ModelScope (modelscope.cn) an
alternative source for model files, behind a setting. Hugging Face stays the default and the authority a
plan is made from; ModelScope is tried only in the order you choose.

- **Source order (Settings → Network).** Four choices: *Hugging Face only* (the default, exactly the
  behaviour of earlier versions), *Hugging Face, then ModelScope*, *ModelScope, then Hugging Face*, and
  *ModelScope only*. The order is stated in the settings and on the prepare page — nothing switches
  source silently when the setting says Hugging Face only. While a download runs, the prepare page names
  the source that is serving the bytes.
- **What ModelScope serves.** ModelScope carries most GGUF repositories under the same `owner/name` and
  the same bytes. Its download address is `modelscope.cn/models/{repo}/resolve/{revision}/{file}`; its
  file listing (`/api/v1/models/{repo}/repo/files`) gives each file's size and SHA-256, and its default
  branch is called `master` there. A repository ModelScope does not carry fails over to the next source
  in your order, keeping every byte already downloaded.
- **Checks are unchanged.** Every file is still verified against the fingerprint the plan declared
  (from Hugging Face): size and SHA-256. A file whose bytes fail that check is never stored, from
  either source. Before quarantining it, the download retries once from the next source (the bad bytes
  are deleted, never mixed with the retry's), and a final mismatch is reported with the source named.
- **Copy links follow the choice.** The prepare page's *Copy download links* puts the chosen source's
  addresses on the clipboard, one per line; with ModelScope first, the Hugging Face addresses are
  offered beside them as the fallback. A native pack plan offers only Hugging Face links: native packs
  and engine builds remain Hugging Face (and GitHub) downloads.
- **Token.** Public ModelScope files need no token. An optional ModelScope token can be saved in
  Settings; like the Hugging Face token it is kept in the operating system's credential store, shown
  only as saved/not saved, and sent only to ModelScope origins — never to Hugging Face, a mirror, or a
  CDN redirect target. The two tokens are kept apart.
- **CLI.** `plinth download` gained `--modelscope-endpoint`, shares the settings' source order, and its
  `--dry-run`/JSON output names the source that answered.

### What is not in this version

- **Thunder/迅雷 is not implemented.** There is no integration with Thunder or any external download
  manager, and no link is handed to one. That needs a compliance review first (what a third-party
  download manager may do with the URLs, accounts and traffic it is given), which has not happened; the
  copy-links action above remains the manual path.
- ModelScope mirrors of *native packs* and *engine builds* are not used. Only model files (GGUF first)
  can come from ModelScope; everything else stays where it was.
- Not every Hugging Face repository exists on ModelScope under the same id, and a ModelScope copy can
  lag or differ. That is exactly what the fallback and the fingerprint check are for: a different file
  is refused, never quietly accepted.
- The Hub search and probe still read Hugging Face (with the configured endpoints). Choosing ModelScope
  changes where files are downloaded from, not where models are discovered or judged.

---

## 中文

### ModelScope 成为真正的下载来源（#80 第二阶段）

0.1.6 只做了复制下载链接。这个版本把 ModelScope（modelscope.cn）做成模型文件的可选来源，放在设置里。Hugging Face 仍是默认，也是计划的依据；ModelScope 只在你选的顺序里尝试。

- **来源顺序（设置 → 网络）。** 四个选择：*只用 Hugging Face*（默认，和以前完全一样）、*Hugging Face 然后 ModelScope*、*ModelScope 然后 Hugging Face*、*只用 ModelScope*。顺序写在设置里，也写在准备页上——设置说只用 Hugging Face 时，不会悄悄换源。下载进行时，准备页会写明正在提供字节的来源。
- **ModelScope 提供什么。** ModelScope 上大多数 GGUF 仓库和 Hugging Face 同名同内容。它的下载地址是 `modelscope.cn/models/{仓库}/resolve/{版本}/{文件}`；它的文件列表给出每个文件的大小和 SHA-256，默认分支那里叫 `master`。ModelScope 没有的仓库会按你的顺序退到下一个来源，已下载的字节保留。
- **校验不变。** 每个文件仍按计划声明的指纹（来自 Hugging Face）校验大小和 SHA-256。校验不过的文件两边都不会入库。隔离之前，下载会从下一个来源重试一次（坏字节删掉，不与重试混用）；最后仍不一致时，错误会写明来源。
- **复制链接跟随选择。** 准备页的「复制下载链接」放的是所选来源的地址，每行一个；选了 ModelScope 优先时，旁边还提供 Hugging Face 的退回链接。原生包计划只给 Hugging Face 链接：原生包和引擎仍从 Hugging Face（和 GitHub）下载。
- **令牌。** 公开的 ModelScope 文件不需要令牌。设置里可以存一个可选的 ModelScope 令牌；和 Hugging Face 令牌一样，它存在操作系统的凭据库里，界面只显示已保存/未保存，只发给 ModelScope，不发给 Hugging Face、镜像或 CDN 跳转目标。两个令牌分开存放。
- **命令行。** `plinth download` 新增 `--modelscope-endpoint`，和设置共用来源顺序，`--dry-run` 与 JSON 输出会写明回答的来源。

### 这个版本没有的

- **没有接入迅雷。** 不与迅雷或任何外部下载器集成，也不把链接交给它们。这需要先做合规审查（第三方下载器可以拿这些 URL、账号和流量做什么），目前还没做；上面的复制链接仍是手动路径。
- 不使用 ModelScope 上的*原生包镜像*和*引擎构建*。只有模型文件（先是 GGUF）可以来自 ModelScope；其余仍从原来的地方下载。
- 不是每个 Hugging Face 仓库在 ModelScope 上都有同样的编号，ModelScope 的副本也可能滞后或不同。这正是退回和指纹校验存在的原因：不同的文件会被拒绝，不会被悄悄接受。
- Hub 搜索和探测仍读 Hugging Face（按已配置的端点）。选 ModelScope 只改变文件从哪里下载，不改变模型从哪里发现、从哪里判断。
