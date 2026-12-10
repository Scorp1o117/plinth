# Plinth 0.1.6 发布说明 / Release notes

[English](#english) · [中文](#中文)

---

## English

### Download and checksums

- Repository: `https://github.com/Scorp1o117/plinth`
- Release: `https://github.com/Scorp1o117/plinth/releases/tag/v0.1.6`
- Windows installer: `Plinth_0.1.6_x64-setup.exe` (Windows x64, per-user install, no administrator rights)
- Linux package: `Plinth_0.1.6_amd64.deb` (Ubuntu 24.04 or newer and derivatives, x86_64; Debian 13+)
- Linux package: `Plinth_0.1.6_amd64.AppImage` (x86_64, runs without installing)
- Checksums are in the release. The installers are not code-signed; SmartScreen warns on first run on Windows.

Install it over 0.1.5 directly: settings, models and engine builds stay where they are, and no model has to be imported or converted again because of this version. There is still no macOS build. The Linux packages still need **glibc 2.39 or newer** — Ubuntu 24.04+ and Debian 13+; Debian 12 and older are not supported by this build.

0.1.6 is two things: no model is bound to an engine any more, and the feedback from 0.1.5 is finished.

### A model is not bound to an engine

Plinth used to decide whether an engine could be given a model. Both refusals were about identity, not about what a start can do, and both were wrong when you already had the file and wanted to try it.

- **Any `.basalt` pack is a model.** A single `.basalt` file is a model whatever its SHA-256 is. Plinth's published digests (the current pack and the previous one) now only say whether the bytes are *verified*: a pack Plinth did not publish is planned, prepared and started as an unverified third-party pack, named by its file, size and recorded digest, and Basalt decides at load. The card and the plan say so — "Unverified third-party pack: {file}, {size}, SHA-256 {digest}" — and a local card no longer calls a pack "verified" when its digest is not one Plinth published.
- **Every engine keeps its seat.** A GGUF whose family an engine's own documentation does not list is still offered that engine, with `engine_choice_unlisted` ("{engine} does not list this model family; you can still try it, and the engine decides at start") instead of the engine being hidden. For a GGUF that neither Strata nor PolyStrata documents, llama.cpp still leads — it reads the file without a conversion — and the specialists stay listed after it. The desktop card, the CLI order and `plinth run` read the same order, and `--engine` still wins over it. A start that fails still offers the next engine of the order instead of switching by itself.
- **The Hub imports unpublished packs.** Any `.basalt` a repository publishes imports as a model: the repository's own size and SHA-256 are what the import and the download are checked against, and the card marks it unverified when the digest is not Plinth's.
- **Download integrity is unchanged.** Bytes that do not match a published pack's SHA-256 are still refused and retried. A plan is `ready` only for an accepted digest, and for an accepted third-party pack the plan's native-pack block reports that pack's own size and digest with `unverified: true` instead of Plinth's published values.

What is still refused, and why — each message names the file and the engine that reads it:

- a `.basalt` pack given to a GGUF engine, and a `.strata` pack given to anything but Strata: the file format decides, and only that engine reads it;
- a `.strata` pack without its PLE table or its four tokenizer files: no engine can be started without them;
- a card Basalt has no build for: its kernels are Blackwell only (compute capability 12.x), and the release has no build for other cards;
- a download whose bytes do not match the published SHA-256.

### Basalt starts on a 16 GB card

A Basalt launch used to guess `--resident-budget-gib` from the free memory sampled before the launch. On a 16 GB card the engine then saw less free memory than that sample — its own slots and expert cache were already committed — and refused the start (`error: --resident-budget-gib 3.1 too high: 9.0 GiB free, 7.6 GiB reserve … max 1.3`). Plinth reported only "the engine refused its first request (HTTP 503)" after "engine ready", which hid the cause.

- **No budget is sent at all.** Basalt sizes its resident set itself, which is the configuration measured good in [evidence/basalt-official-vs-ours](evidence/basalt-official-vs-ours): it degrades by keeping fewer experts, not by refusing to start. `resident-experts`, `mmap-experts` and `expert-cache` are unchanged.
- **A refusal that names a budget anyway** is retried once with the key omitted, instead of handing the engine its own stale-session maximum back.
- **A failed start shows the engine's own words.** The start failure carries the engine's last `error:` line and the run folder that holds its log — "The engine said: … (run folder: …)" — for a refusal at warm-up and for an engine that exits after `/health`, on the desktop and from the CLI. A running engine that crashes on its own surfaces the same line through the crash message instead of only its exit code.

### Vision and projectors

Every card of a vision model used to say "vision model — no projector file" (`缺投影文件`) even when the repository publishes one. The two cases are two answers now:

- **"projector available"** when the repository ships a projector that is not on this PC yet, with the file and its size that come with the download;
- **"no projector file"** only for a repository that really has none, and the warning badge stays for those;
- a card whose files are here merges the library row's facts, so a downloaded projector clears the note, and a model downloaded without its projector still says the repository has one.

The projector path is also never `null` again. Turning image recognition on with a local model used to fail with "null 文件找不到": a row built the projector's id by stripping `<library>/models` off the file the launch paired, which is nothing for a model imported from another volume — so the setting drew `null (file not found)` and would have saved the word "null" back. A row now takes the id from the file that is really there, so an imported model names the projector beside its weights. A projector you chose whose file is gone is not reported as "automatic" either: the row says which file is missing and where it comes back from, and the model is shown as the one whose projector can still be fetched.

The name rule is one function now (`plinth_core::projector::is_projector`), read by the repository listing, the import scan and the launch's pairing, and it covers the spellings the ecosystem publishes: `mmproj-F16.gguf`, `Model-mmproj-f16.gguf`, `MMPROJ-model.gguf`, `mm_proj-F16.gguf`, `mm-proj-F16.gguf`, `*-projector.gguf` and a vision tower's own name (`Qwen3.8-27B-Uncensored-vision-f16.gguf`). The bare word "vision" is deliberately not a rule — `Granite-Vision-3.3-2B-BE-Q4_K_M.gguf` is the model itself — so a file found only by `-vision-<precision>` has to prove it with its header (architecture clip) before a launch pairs it as `--mmproj`.

### Dialogs and Chinese input

- **The grey/blank detail dialog cannot reappear.** Dialog visibility no longer rides on an animation: the entrance only travels (no opacity), the exit no longer leaves an invisible end state for the next open to inherit, and leftover animations are dropped when a dialog opens. The model detail dialog also draws an in-dialog message when a card or its files are missing, instead of an empty open dialog.
- **The 帮助与反馈 search accepts Chinese again.** The glossary box redrew its list from every `input` event, and an input method sends one per half-typed pinyin syllable inside a composition: the field was replaced, the composition lost, and "n", "ni", "nih" landed as text, so no Chinese could be typed. One rule now holds (`ui/js/compose.js`): nothing is committed while a composition is open, the commit waits for `compositionend` and happens once, on both browser orders. Enter that only chooses an IME candidate no longer runs the model search or the import scan either.
- **Downloaded rows name the model before the quantisation (#84).** A 已下载 row used to be identified by its quantisation alone, so a folder named `UD-Q4_K_XL` became a model of that name and two imports read the same before pressing 用它. The row now leads with the model's own name, then the file or folder it is stored under in smaller text, and keeps the quantisation and size as tags. Long names end in an ellipsis and keep the full text in their title. The prepare page's model block uses the same identity after 用它.

### Thinking off, per request

An OpenAI- or Anthropic-compatible client had no way to ask for no reasoning: whatever it wrote was forwarded untouched, and a reasoning template kept thinking. The gateway now reads four fields and writes the one the running engine reads:

| What you send | Which API | What it means |
|---|---|---|
| `"reasoning_effort": "none"` | OpenAI chat completions | no reasoning |
| `"chat_template_kwargs": {"enable_thinking": false}` | OpenAI chat completions | no reasoning — the chat template's own switch |
| `"thinking": {"type": "disabled"}` | Anthropic Messages | no reasoning (`"enabled"` asks for it) |
| `"enable_thinking": false` (top level) | both | no reasoning, as some vLLM clients send it |

The most specific field wins, a request that says nothing keeps the engine's own default, and nothing is added to a body that did not ask for anything — an agent's request is forwarded byte for byte.

What each engine can honour, honestly: **llama.cpp** does it per request, because the gateway writes `chat_template_kwargs` (`enable_thinking`, merged with the client's own keys) and llama.cpp hands it to the model's Jinja chat template — a template without that switch ignores the key, and the answer still has reasoning. **Strata, PolyStrata and Basalt** decide reasoning when they start (the Strata control server reads `thinking` from its run config, which Plinth writes as `off`), so their bodies are not touched and `GET /health` says `thinking.per_request: false`.

Settings gains one switch for outside clients, off by default: **API requests ask for no thinking**. Off, only a request that asks gets no reasoning; on, every request that says nothing gets no thinking too, while a request that asks for thinking still gets it. A running gateway reads it on the next request (no restart), and `plinth run`, `plinth serve` and `plinth gateway` read it from the same `settings.json`. The field table is in [cli-for-agents.md](cli-for-agents.md).

### Linux: one card per slot, and the command inside the AppImage

- **One entry per GPU.** `plinth hw --json` and the desktop hardware card carry the PCI bus id and the UUID of every adapter, and a card is listed once when two sources describe it: `nvidia-smi` is asked for `uuid` and `pci.bus_id`, the sysfs reader takes the slot from the device's `uevent` (with the symlink target as a fallback), and both spellings of the domain (`00000000:01:00.0`, `0000:01:00.0`) normalise to one form. The facts only one source has (compute capability, driver, free VRAM) are merged in, so an NVIDIA card read twice keeps its compute capability. Two different cards stay two even with the same name and size, an adapter with no identity is never merged by name, and `plinth hw` prints the identity on each line so two identical cards read as two slots.
- **Linux wording, only where the Linux build reads it.** The hardware summary names a Unix volume by its mount point instead of "Drive /", the probe notes say "sysfs DRM adapters" instead of Get-PhysicalDisk and the storage IOCTL, and engine and install notes drop "Windows" where the package is not Windows-only: no "has no Windows package", no `llama-server.exe`, and no `plinth.exe` in the command-line setting (the binary is `plinth` on Linux). CLI help examples use a relative library, and the library-remove prompt says "Recycle Bin" rather than "Windows Recycle Bin".
- **The bundled `plinth` is found inside the AppImage.** The AppImage carries the command line at `usr/lib/Plinth/plinth` beside the app's resources, not in `usr/bin` next to the desktop binary, so the app reported it missing inside the package. The lookup tries next to the app first (the Windows setup, the deb's `/usr/bin`, a developer build), then the AppImage mount (`$APPDIR`, exported by the package's `AppRun`) and the extracted `squashfs-root` tree where the app runs from `usr/bin`, and reports the first candidate that is a file.

### Native Strata packages

Both reports came from Plinth building the dependent paths from whichever file had been selected.

- **The package is resolved once, from its package root (#75).** A saved selection that pointed at `MTP/Qwen4-35B-A3B-MTP-ptq-*.strata` — a 0.38 GB draft layer — had the engine given `MTP\…\Qwen4-35B-A3B-PLE-Q4.gguf`, which does not exist, so the start failed with `os error 2`. Plinth now resolves the package from the package root: the files it registered for the model (the download's manifest, the import's record and the paths it references) first, then the folder of the selected file and the folders above it, and it picks the main pack among them (the published name first, else the largest pack that is not a companion). A selection that names a companion prepares the main pack beside it and the plan says so; a folder that holds only companions is refused with what they are and where the model is expected, never prepared as a 0.38 GB model.
- **Vision and MTP companions are not models.** `Vision.strata` and the `MTP/` draft layer are companions of a pack: the library row, the local card and the Hub's native-pack candidate name the pack, not them, and a folder of companions alone says exactly that instead of "no weights in this folder".
- **Missing companions are coded errors (#94).** An import that missed the repository's `tokenizer/` folder could only say `chat_template.jinja is missing`, without the other three names or the folder they belong in. `strata_ple_missing` now names the table, every place searched and the fix; `strata_tokenizer_missing` lists the files that are really missing, says they belong in `<main pack folder>\tokenizer\`, and that they come from the same Hugging Face repository as the pack. The import preview warns about the same files and still imports, since you may add them later. A plan or a start of an incomplete package refuses with that message instead of a bare `os error 2` while hashing a file that is not there.
- **"Open the model folder".** The prepare page names the package and offers one button that opens the pack's folder — inside the library, or the folder Plinth itself imported from, never an arbitrary path.

### The engine start-up test has progress (#55)

A found build's start-up test ran behind a button that only said "Testing…" for up to a minute, and its result was a toast. The row now keeps a busy state while the test runs: elapsed time, an indeterminate bar until the test reports steps, then the steps themselves as each check finishes. Duplicate clicks are refused, and the result stays in the same row — pass and activation with the smoke steps, or the engine's own error and the build that stays active. The start-up test tells the desktop about each finished step for llama.cpp, Strata, PolyStrata and Basalt.

The log line about a successful automatic update was already made accurate in 0.1.5 (the running version, not the attempted marker, decides); this version adds the explicit test, so the warning about a failed attempt cannot come back for a successful update.

### Copy a download link (#80)

The prepare page's file list now has a **Copy download links** action. It puts one URL per line on the clipboard — the Hugging Face resolve address of the model file first, then its companions in order (a split model's shards, its projector, or a native pack's PLE and `tokenizer/` files) — so the files can be fetched with a mirror or an external download manager and imported afterwards. The download settings carry a short note saying the same. There is no ModelScope adapter and no Thunder/迅雷 integration in this version, and no network probe or automatic source switching.

### Known limits

- There is no macOS build.
- The in-app updater does not cover the Linux packages: update a Linux install by downloading the new package. The Linux packages are unsigned.
- ModelScope and other domestic mirrors, and external downloaders such as Thunder/迅雷, are not in this version — there is no adapter for either yet, and Thunder needs a compliance review first.
- The old → new MTP weight upgrade is not part of this version.
- The Windows installer is not Authenticode-signed, so SmartScreen warns on first run; the update signature is separate and is in place.
- Downgrade protection lives in the setup itself, so the 0.1.0 and 0.1.1 setups still replace a newer install; 0.1.2 and later refuse and change nothing.
- Verification is still one Windows PC (RTX 5070 Ti 16 GB, 32 GB RAM) and a small set of model files, and the interface marks estimates as estimates. The native Strata package changes were checked by unit tests and the import scan, not by a real pack start: the machine that wrote them has no GPU and no Strata package.

---

## 中文

### 下载与校验

- 仓库：`https://github.com/Scorp1o117/plinth`
- 发布页：`https://github.com/Scorp1o117/plinth/releases/tag/v0.1.6`
- Windows 安装包：`Plinth_0.1.6_x64-setup.exe`（Windows x64，每用户安装，不需要管理员权限）
- Linux 包：`Plinth_0.1.6_amd64.deb`（Ubuntu 24.04 及以上及其衍生版，x86_64；Debian 13 及以上）
- Linux 包：`Plinth_0.1.6_amd64.AppImage`（x86_64，不安装直接运行）
- 校验值在发布页里。安装包没有代码签名，Windows 上首次运行会弹 SmartScreen。

可以从 0.1.5 直接装上来：设置、模型和引擎构建都留在原地，这个版本不会让任何模型需要重新导入或重新转换。还没有 macOS 版本。Linux 包仍然要求 **glibc 2.39 或更新**——Ubuntu 24.04+、Debian 13+；Debian 12 及更早不支持这个构建。

0.1.6 做两件事：模型不再和引擎绑定，以及把 0.1.5 的反馈收尾。

### 模型不再和引擎绑定

以前 Plinth 会替你判断一个引擎能不能拿到一个模型。这两个拒绝说的都是「身份」，不是「一次启动能不能做成」，而当你手里已经有文件、想试一下的时候，它们都是错的。

- **任何 `.basalt` 包都是模型。** 一个 `.basalt` 文件不管 SHA-256 是什么都是模型。Plinth 自己发布的摘要（当前包和上一个包）现在只说明这份字节是否 *已校验*：不是 Plinth 发布的包，会作为未验证的第三方包被规划、准备和启动，带上文件、大小和记下的摘要，能不能加载由 Basalt 自己判断。卡片和方案会写出来——「未验证的第三方包：{file}，{size}，SHA-256 {digest}」——本地卡片也不会再给一个不是 Plinth 发布摘要的包标「已验证」。
- **每个引擎都留在列表里。** 一个家族不在某引擎自己文档里的 GGUF，仍然会给出这个引擎的座位，并带上 `engine_choice_unlisted`（「{engine} 的文档里没有这个模型家族；你仍然可以试，加载时由引擎决定」），而不是把这个引擎藏掉。Strata 和 PolyStrata 都没有在文档里写过的 GGUF，仍然是 llama.cpp 排在最前——它不用转换就能读这个文件——两个专家引擎按顺序列在后面。桌面卡片、命令行顺序和 `plinth run` 读的是同一个顺序，`--engine` 仍然压过它。启动失败仍然会给出顺序里的下一个引擎，而不是自己换。
- **Hub 接受未发布的包。** 仓库发布的任何 `.basalt` 都会作为模型导入：导入和下载核对的是仓库自己的大小和 SHA-256，摘要不是 Plinth 的就在卡片上标成未验证。
- **下载校验没有变。** 和发布摘要不符的字节仍然会被拒绝并重试。方案只对已接受的摘要才是 `ready`，而对已接受的第三方包，方案里的原生包一块报的是这个包自己的大小和摘要，带 `unverified: true`，不是 Plinth 发布的那组值。

仍然会被拒绝的，以及为什么——每条消息都点名文件和读它的引擎：

- 把 `.basalt` 包给 GGUF 引擎、把 `.strata` 包给 Strata 以外的引擎：文件格式决定，只有那个引擎读它；
- 缺 PLE 表或四个 tokenizer 文件的 `.strata` 包：没有它们引擎起不来；
- Basalt 没有构建的显卡：它的内核只编译给 Blackwell（计算能力 12.x），这个发布里没有其他显卡的版本；
- 下载的字节和发布摘要不符。

### Basalt 在 16 GB 显卡上也能启动

以前 Basalt 启动会按启动前采样的空闲内存去猜 `--resident-budget-gib`。在 16 GB 显卡上，引擎那一刻看到的空闲内存比采样值更低——它自己的 slot 和专家缓存已经占住了——于是拒绝启动（`error: --resident-budget-gib 3.1 too high: 9.0 GiB free, 7.6 GiB reserve … max 1.3`）。而 Plinth 在「engine ready」之后只报了一句「引擎拒绝了第一个请求（HTTP 503）」，把原因整个盖住了。

- **干脆不传预算。** 常驻集由 Basalt 自己定，也就是 [evidence/basalt-official-vs-ours](evidence/basalt-official-vs-ours) 里量出来好用的那套配置：它靠少放几个专家来降级，不靠拒绝启动。`resident-experts`、`mmap-experts` 和 `expert-cache` 没有改。
- **如果它仍然点名了预算**，会把那个键去掉重试一次，而不是把它自己上一轮的陈旧上限原样还回去。
- **启动失败会显示引擎自己那句话。** 启动失败现在带着引擎最后一行 `error:` 和存着它日志的运行目录——「引擎说：……（运行目录：……）」——预热阶段被拒绝、`/health` 之后退出，这两种情况都有，桌面和命令行都一样。运行中自己崩掉的引擎，也通过崩溃消息显示同一行，不再只给一个退出码。

### 看图模型与投影文件

以前每个看图模型的卡片都写「看图模型 · 缺投影文件」，哪怕仓库里就发布了投影文件。现在是两种回答：

- 仓库发布了投影文件、但这台电脑上还没有时，写**「投影文件可下载」**，并带上跟着下载一起来的文件名和大小；
- 只有仓库真的没有投影文件时，才写**「缺投影文件」**，警告角标也只留给这几种；
- 文件已经在本地的卡片会合并库里那一行的事实，所以下载了投影文件就不再提示，而下载时没带投影文件的模型仍然会写仓库里有。

投影文件的路径也不会再是 `null`。用本地模型打开图片识别以前会失败在「null 文件找不到」：那一行是从启动配上的文件里剥掉 `<library>/models` 前缀来算投影文件 id 的，对从另一个盘导入的模型来说什么都剥不掉——于是设置里画出 `null (file not found)`，还会把「null」这个词存回去。现在这一行按真正在的那个文件取 id，导入的模型会把它身边的投影文件说出来。你自己选过、但文件已经不在的那个投影文件，也不会再被当成「自动」：这一行会说缺的是哪个文件、从哪里能补回来，模型显示成「投影文件可下载」那一种。

认名字现在是一个函数（`plinth_core::projector::is_projector`），仓库列表、导入扫描和启动配对读的是同一条规则，覆盖生态里真在用的写法：`mmproj-F16.gguf`、`Model-mmproj-f16.gguf`、`MMPROJ-model.gguf`、`mm_proj-F16.gguf`、`mm-proj-F16.gguf`、`*-projector.gguf`，以及视觉塔自己的名字（`Qwen3.8-27B-Uncensored-vision-f16.gguf`）。单说「vision」故意不算规则——`Granite-Vision-3.3-2B-BE-Q4_K_M.gguf` 是模型本身——所以只靠 `-vision-<精度>` 认出来的文件，要在读过头（architecture 是 clip）之后才会被启动当成 `--mmproj` 配上。

### 对话框与中文输入

- **灰屏／空白的详情对话框不会再来。** 对话框的可见性不再挂在动画上：进场只走位移（不带透明度），退场不再留下一个下一次打开会继承的不可见终态，打开时也会清掉残留动画。模型详情对话框在卡片或文件缺失时会在框里写一句话，而不是开出一个空框。
- **帮助与反馈的搜索又能打中文了。** 术语表的输入框每来一个 `input` 事件就重画一次列表，而输入法在一个组字过程中每敲半个拼音就发一个 `input`：输入框被换掉、组字丢了，「n」「ni」「nih」直接落成了文字，中文打不进去。现在只有一条规则（`ui/js/compose.js`）：组字没结束什么都不提交，提交等 `compositionend` 并且只提交一次，两种浏览器顺序都照顾到。只为选输入法候选词按的 Enter，也不会再触发模型搜索或导入扫描。
- **已下载列表先说模型名，再说量化（#84）。** 以前 已下载 的一行只按量化来认，于是名字叫 `UD-Q4_K_XL` 的导入文件夹就成了一个叫 `UD-Q4_K_XL` 的模型，两个导入的模型在点「用它」之前读起来一模一样。现在这一行先写模型自己的名字，再用小字写它存在哪个文件或文件夹下，量化和大小留作标签。名字太长会截断并且把全文放进 title。点「用它」之后准备页的模型块也用同一套身份。

### 可以按请求关掉思考

OpenAI 或 Anthropic 兼容的客户端以前没有办法要求「不要思考」：它写什么就原样转发什么，推理模板照样思考。网关现在读四个字段，并把运行中的引擎真正读的那个写进去：

| 你发送的 | 哪个接口 | 含义 |
|---|---|---|
| `"reasoning_effort": "none"` | OpenAI chat completions | 不思考 |
| `"chat_template_kwargs": {"enable_thinking": false}` | OpenAI chat completions | 不思考——聊天模板自己的开关 |
| `"thinking": {"type": "disabled"}` | Anthropic Messages | 不思考（`"enabled"` 是要思考） |
| `"enable_thinking": false`（顶层） | 两个都认 | 不思考，有些 vLLM 客户端这么发 |

写得最具体的字段优先，什么都没说的请求保留引擎自己的默认值，没要求什么的请求体一个字节都不加——agent 的请求原样转发。

每个引擎到底能不能做到，这里说实话：**llama.cpp** 是按请求做到的，因为网关会写 `chat_template_kwargs`（`enable_thinking`，和客户端自己带的键合并），llama.cpp 把它交给模型的 Jinja 聊天模板——模板里没有这个开关就会忽略这个键，回答里照样有推理。**Strata、PolyStrata 和 Basalt** 是启动时决定思考的（Strata 控制服务从运行配置里读 `thinking`，Plinth 写的是 `off`），所以它们收到的请求体不会被改动，`GET /health` 会说 `thinking.per_request: false`。

设置页多了一个给外部客户端用的开关，默认关：**API 请求不要求思考**。关着，只有主动要求的请求才不思考；打开，什么都没说的请求也不思考，而主动要思考的仍然有思考。运行中的网关下一个请求就按新值走（不用重启），`plinth run`、`plinth serve` 和 `plinth gateway` 读的是同一个 `settings.json` 里的这项。字段表在 [cli-for-agents.md](cli-for-agents.md)。

### Linux：一张卡一行，命令在 AppImage 里

- **一张显卡一行。** `plinth hw --json` 和桌面硬件卡现在带着每块显卡的 PCI 总线号和 UUID，两个来源描述同一块卡时只列一次：向 `nvidia-smi` 要 `uuid` 和 `pci.bus_id`，sysfs 读设备的 `uevent`（读不到就用链接目标兜底），domain 的两种写法（`00000000:01:00.0`、`0000:01:00.0`）归一成一种。只有一边有的事实（计算能力、驱动、空闲显存）会合并进来，所以被读了两次的 NVIDIA 卡仍然带计算能力。两张不同的卡同名同容量也还是两张，没有身份的适配器绝不会按名字合并，`plinth hw` 会把身份打在每一行上，两块一模一样的卡读起来就是两个槽位。
- **Linux 的措辞，只改 Linux 构建会读到的地方。** 硬件摘要按挂载点称呼 Unix 卷，不再叫「Drive /」；探测注释写「sysfs DRM 适配器」，不再提 Get-PhysicalDisk 和存储 IOCTL；引擎和安装说明在不是 Windows 专属的地方去掉「Windows」——没有「没有 Windows 包」，没有 `llama-server.exe`，命令行设置里也没有 `plinth.exe`（Linux 上这个二进制叫 `plinth`）。命令行帮助的例子用相对库路径，删除库的提示说「回收站」，不说「Windows 回收站」。
- **AppImage 里的 `plinth` 找得到了。** AppImage 把命令行放在应用资源旁边的 `usr/lib/Plinth/plinth`，不在桌面二进制旁边的 `usr/bin`，所以应用在包里报「找不到命令」。现在先找应用旁边（Windows 安装包、deb 的 `/usr/bin`、开发构建），再找 AppImage 的挂载点（`$APPDIR`，包的 `AppRun` 会导出）和解包出来的 `squashfs-root`（那里的应用从 `usr/bin` 跑），报第一个真的是文件的位置。

### Strata 原生包

两个报告是同一个来路：Plinth 拿「被选中的那个文件」去拼所有相关路径。

- **一个包只解析一次，从包根开始（#75）。** 一个存下来的选择指向了 `MTP/Qwen4-35B-A3B-MTP-ptq-*.strata`——一个 0.38 GB 的草稿层——引擎却拿到 `MTP\…\Qwen4-35B-A3B-PLE-Q4.gguf`，这个文件不存在，启动就死在 `os error 2`。现在从包根解析这个包：先是 Plinth 为这个模型记过的文件（下载的清单、导入的记录和它引用的路径），然后是选中文件所在目录和它上面的目录，在其中挑主包（先认发布的名字，否则取最大的、不是附件的那个包）。选中的是附件时，会准备它旁边的主包，方案里也这么说；只有附件的文件夹会被拒绝，并说清它们是什么、模型应该在哪，绝不会被当成一个 0.38 GB 的模型去准备。
- **视觉和 MTP 附件不是模型。** `Vision.strata` 和 `MTP/` 草稿层是包的附件：库里的行、本地卡片和 Hub 的原生包候选都写这个包，不写它们；只有附件的文件夹会直接这么说，而不是「这个文件夹里没有权重」。
- **缺附件是带码的错误（#94）。** 一个漏了仓库 `tokenizer/` 文件夹的导入以前只能说一句 `chat_template.jinja is missing`，不说另外三个名字、不说它们属于哪个文件夹。`strata_ple_missing` 现在点名那张表、找过的每个地方和怎么补；`strata_tokenizer_missing` 列出真正缺的文件，说它们属于 `<主包目录>\tokenizer\`，并且和包来自同一个 Hugging Face 仓库。导入预览会对同样几个文件给出提醒，并且照样导入，因为你可能稍后再补。不完整的包在出方案或启动时，会用这条消息拒绝，而不是在算一个不存在的文件时抛一个光秃秃的 `os error 2`。
- **「打开模型文件夹」。** 准备页会写出是哪个包，并给一个按钮打开包的文件夹——在库里，或者 Plinth 自己导入时的那个文件夹，绝不是任意路径。

### 引擎启动测试有进度了（#55）

找到一个构建之后的启动测试，以前只藏在一个写着「测试中…」的按钮后面，最长要等一分钟，结果还是一个会消失的提示。现在这一行在测试期间保持忙碌状态：已用时间，测试还没报步骤时是一条不确定的进度条，之后每完成一项检查就列出这一项。重复点击会被拒绝，结果留在同一行里——通过并启用，带上冒烟测试的步骤；或者引擎自己的错误，以及仍然是当前构建的那个。启动测试会把每一步完成告诉桌面（llama.cpp、Strata、PolyStrata、Basalt 都有）。

自动更新成功之后的那行日志，0.1.5 里已经改准了（按真正运行的版本判断，不看「尝试过」的标记）；这个版本补上了明确的测试，让「上一次尝试更新失败」的警告不可能再出现在一次成功的更新之后。

### 复制下载链接（#80）

准备页的文件列表多了 **复制下载链接**：每行一个 URL，先是模型文件，再按顺序是它的伴生文件（分片、投影仪，或原生包的 PLE 与 `tokenizer/` 文件），可以拿镜像或外部下载器取下来后再导入。下载设置里有一句同样的说明。这个版本没有 ModelScope 适配器，也没有迅雷接入，不会探测网络或自动切源。

### 已知限制

- 还没有 macOS 版本。
- 应用内更新覆盖不到 Linux 包：Linux 版靠下载新包升级。Linux 包没有签名。
- ModelScope 等国内镜像，以及迅雷这类外部下载器，都不在这个版本里——两个都还没有适配器，迅雷还要先过合规。
- 旧的 MTP 权重升级到新的一套，不在这个版本里。
- Windows 安装包没有 Authenticode 签名，首次运行会弹 SmartScreen；更新签名是另外一套，已经在用。
- 拒绝降级的逻辑在安装器自己身上，所以 0.1.0 和 0.1.1 的安装包仍然会覆盖更新的版本；0.1.2 及以后会拒绝并且什么都不改。
- 验证仍然是一台 Windows 桌面（RTX 5070 Ti 16 GB、32 GB 内存）和一小批模型文件，界面里估算的地方都标了估算。Strata 原生包的改动是靠单元测试和导入扫描验的，没有真的启动一个原生包：写下这些改动的那台机器上没有显卡，也没有 Strata 的包。
