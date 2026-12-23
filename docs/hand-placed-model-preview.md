# Hand-placed split GGUF: a read-only preview with an explicit path / 手动放入的分片 GGUF：只读预览

This page is for a split GGUF whose files you put by hand inside your Plinth library, for example
`<library>\models\local\<model>\<model>-00001-of-00002.gguf`. The desktop model list and the import dialog
use Plinth's own library layout: a file placed directly under `models/local/<model>/` may not appear in
the desktop list, and adding its folder from the app is refused because the folder is already inside the
library. This procedure does not change that. It opens the file by its **explicit path** and shows what
Plinth would do with it; it does **not** make the library discover or register the model, and it does not
add the file to any model list or change what the list shows. If the model was not listed before, it stays
unlisted.

Leave the files where they are. Do not move, rename or delete existing model-library files, and do not
hand-write a manifest, import sidecar, `plinth.model.json` or library index to force discovery. Hand-made
records are not valid registration and are not needed to preview the explicit path.

## What you need

- **The first part of the split**, for example `My Model-00001-of-00002.gguf`, at a path you know. Plinth's
  command line accepts the first part of a split model; it resolves the remaining parts itself, for example
  `My Model-00002-of-00002.gguf` in the same folder.
- **Standard split names in one folder.** The standard names are
  `name-00001-of-00002.gguf`, `name-00002-of-00002.gguf`, ... (five-digit part number and five-digit total,
  `.gguf` extension). Every part must be in the same folder as the part you name. Plinth does not look in
  `imported/` or another subfolder for a missing part. It tolerates a unique extension-case variant such as
  `.GGUF` and common downloader suffixes such as `-2` or `(1)`, but the plain names are the reliable form. A
  missing or ambiguous part is refused with `ShardMissing` (or a related error naming the expected file);
  the preview never renames, moves or substitutes a file.
- **The `plinth` command and an engine build Plinth can see.** On Windows, if `plinth` is not on your PATH,
  use the command installed with the app; Settings → Command line can add it to PATH. If you do not pass
  `--library`, Plinth uses `PLINTH_LIBRARY` or the library saved in the app; passing `--library` makes the
  target library explicit. It takes the library root (the folder that contains `models/`), not the model
  folder itself. The command line does not create a library folder; if no library is chosen (`--library`,
  `PLINTH_LIBRARY`, or the app's saved choice), it fails with a usage error.

## Preview command

Substitute your own library root, model folder and first-shard filename. The examples include spaces in
the paths on purpose: quote the paths, keeping the standard five-digit part/total shard names.

```powershell
plinth run "D:\Plinth Models\models\local\My Model\My Model-00001-of-00002.gguf" --library "D:\Plinth Models" --engine llama_cpp --dry-run
```

Add `--json` for the structured result (one JSON object on stdout, as described in
[cli-for-agents.md](cli-for-agents.md)):

```powershell
plinth run "D:\Plinth Models\models\local\My Model\My Model-00001-of-00002.gguf" --library "D:\Plinth Models" --engine llama_cpp --dry-run --json
```

`--dry-run` is a visible alias of `--print-only`; either flag gives the same preview. On Linux use the
same arguments with `/` paths and the installed `plinth` command. The second shard for this example is
`My Model-00002-of-00002.gguf` in the same folder.

### Engine choice

For a split GGUF, the relevant `--engine` values are `llama_cpp`, `polystrata`, `strata` and `basalt`.
Without `--engine`, Plinth uses its recommended order for this PC and this file, and prints that order;
the recommendation depends on the hardware and model family (for example, a family no specialist reads
in place puts llama.cpp first). The chosen and recommended order is printed, and `--engine` always wins
over the recommendation.

For a plain GGUF read-only preview, `--engine llama_cpp` is the simplest choice: llama.cpp reads the GGUF
directly and does not convert it. Strata and Basalt GGUF routes can have a preparation or conversion step
for a real start; the preview can show that plan and report `not_ready`, but it performs none of it. Native
`.strata` and `.basalt` packs are not split GGUF files and need their matching engine; a `.basalt` pack is
refused with `--engine llama_cpp`.

## What `--dry-run` checks and what it does not do

The preview is **read-only with respect to your model files and model registration**; that is not a
blanket guarantee that no file anywhere is read, hashed or written. With the example's installed
`llama.cpp` build, `plinth run --dry-run` first runs the read/planning phase (it reads the library setting
if needed, without creating the library folder; opens the model and reads its GGUF headers and metadata;
resolves the engine order and side inputs; and checks the plan). It then returns to print the preview
before the gateway, security setup or runtime starts.

- **What it does not do.** It does not start an engine or gateway process, run `nvidia-smi` or another
  hardware probe program (memory and the NVIDIA driver library are read in the current process), create a
  run folder or local management token, import or download an engine build, convert or prepare files,
  write a model digest record, model settings, model manifest, import sidecar or library model index, or
  modify, move, copy, rename or delete your model files. The JSON result carries `dry_run: true` and
  `writes_nothing: true`.
- **Do not over-read `writes_nothing`.** The preview still reads headers, metadata, settings and build
  information. The planning phase also probes the engine order and build records for the other engines,
  so an unfinished engine build-record journal can be completed or rolled back in an engine build folder.
  Other engine choices or a missing/discovered build can run additional planning, discovery or
  build-record checks: these can read or hash engine, control, converter or tokenizer files. This page's
  `--engine llama_cpp` preview still does not read the full model weights to hash them or write a model
  digest record, and it never modifies your model files. Do not treat `--dry-run` as a promise of no I/O,
  no hashing and no writes anywhere.
- **`ready: false` is not a file write or an automatic repair.** Read `not_ready` in the text or JSON output.
  Common reasons are that no engine build is in the library yet (the preview may name a discovered build a
  real start would import, but imports nothing), or that a specialist engine needs a preparation/hash step
  first. The preview does not install, prepare or convert anything to make itself ready. Missing parts, an
  unreadable or non-GGUF file, a malformed split name, or no usable build found at all is an error. Add
  `--json` to inspect `dry_run`, `writes_nothing`, `ready`, `not_ready`, `engine_order`, `steps`, `derived`,
  `inputs.hashed`, `import`, `estimate` and `hardware`; `command_line`, `bat` and `files` are filled only
  when `ready` is true.
- **No discovery or registration.** No row is added to the desktop list, no model-list entry is changed,
  and no manifest or sidecar is created. The import dialog's inside-library refusal and any preview hints
  it shows are unchanged; they do not turn this preview into an import.

### Top-level file count is not a model count

On current main, an in-library import preview can show the line “Top-level regular files: N. Registration
status: unconfirmed.” (`local_model_top_level` in JSON). N is a bounded count of immediate regular files in
the selected folder, including top-level companion files; subdirectories are not entered and the signal can
be absent when path/link/entry checks fall back. It is **not a model count**, does not prove that the shards
are complete or registered, and does not make the model appear in the list. The hint is separate from the
explicit `plinth run` preview above.

### Do not confuse the preview with a real start

Removing `--dry-run` starts the gateway and engine and is **not** a write-free operation. A real start
writes a run folder with launch files and logs, records capability information for the build, can import a
discovered engine build into the library, and specialist engines can record input digests and create
prepared or converted files. `--smoke` is also a real start: it starts the model, sends short requests and
stops. Use `--dry-run` when you only want the preview; this page makes no promise that a real start leaves
the library untouched.

## Companion and split boundaries

- **Vision projector (`mmproj*.gguf`).** For this explicit hand-placed layout, automatic pairing looks for
  a projector directly beside the selected model file (the same folder). A projector in `imported/` or a
  parent folder is not paired automatically. There is no `--mmproj` option on `plinth run`; with
  `--engine llama_cpp`, passing `--mmproj` or `-mm` through `--extra-arg` is refused. A projector already
  beside the shards stays where it is; the preview reports the pairing it found.
- **A separate draft/MTP GGUF.** `plinth run` has no `--draft-model` option and does not automatically pair
  a sibling draft file. With `--engine llama_cpp`, passing `-md`, `--model-draft` or `--spec-draft-model`
  through `--extra-arg` is refused. MTP blocks stored inside the selected model are handled by the engine;
  a separate draft companion in the folder is left untouched and is not promised to be used.
- **PLE table (Strata only).** `--ple-gguf FILE` explicitly names a PLE table for Strata. The file must
  contain `per_layer_token_embd.weight`; if it is outside the model's shards it must be a standalone pure
  PLE table. When the last split part is missing, an explicit table can fill it only when the GGUF headers
  prove the missing part is only that PLE table and the split counters match; otherwise the original
  missing-shard refusal remains. The file is read in place and is not copied, moved or added to the shards.
  Other engines do not read it (llama.cpp reports that it is unused).
- **Other files in the folder.** Top-level support files such as `config.json` or tokenizer files are not
  split shards and are not turned into a model. Only standard shard names, the same-folder rule and the
  side inputs above decide what this preview opens.

## Version note: v0.2.0 and current main

The explicit `plinth run ... --dry-run` flow for a split GGUF, including `--engine llama_cpp`, the four
engine names above, `--ple-gguf` and the standard split-name rules, is present in the v0.2.0 release as
well as on current main. v0.2.0 already has the inside-library import refusal, but it predates later main
additions, such as the optional in-library preview hints (including the unconfirmed top-level count
described above) and the NInfer CLI adapter for native `.ninfer` packs. On v0.2.0 the top-level count hint
paragraph does not apply; use the explicit `--dry-run` command shown above. The rest of this page describes
current main unless a paragraph says otherwise.

## Related documentation

- [The plinth command for agents and scripts](cli-for-agents.md): the full CLI contract, exit codes,
  `--dry-run` fields and engine options.
- [README](../README.md): installation, quick start and engine overview.

---

## 中文

本页面向把分片 GGUF 文件手动放进 Plinth 模型库的情况，例如
`<模型库>\models\local\<模型>\<模型>-00001-of-00002.gguf`。桌面端的模型列表和导入对话框按 Plinth
自己的模型库布局工作：直接放在 `models/local/<模型>/` 下面的文件可能不会出现在桌面列表中，而用应用去添加这个
文件夹又会因为它已经在模型库内部而被拒绝。本流程不改变这一点：它用**显式路径**打开文件，展示 Plinth
会怎样处理它；**不会让模型库自动发现或登记这个模型**，不会把这个文件加入任何模型列表，也不会改变列表
已经显示的内容。如果这个模型之前不在列表里，预览之后仍然不在。

文件留在原处即可。不要移动、重命名或删除模型库里已有的模型文件，也不要手写 manifest、导入 sidecar、
`plinth.model.json` 或模型库索引来强行让应用发现它。这些既不是本预览的登记方式，预览显式路径也不需要它们。

### 需要准备什么

- **分片的第一片**，例如 `My Model-00001-of-00002.gguf`，以及它所在的完整路径。命令行接受分片模型的
  第一片，并会自行解析其余分片，例如同一文件夹里的 `My Model-00002-of-00002.gguf`。
- **所有分片使用标准命名并放在同一个文件夹。** 标准名是
  `name-00001-of-00002.gguf`、`name-00002-of-00002.gguf`……（分片序号和总片数各五位数字，扩展名
  `.gguf`）。每一片都必须和你在命令行指定的那一片位于同一文件夹。Plinth 不会去 `imported/` 或其他子文件夹
  寻找缺失的分片。它容忍唯一的扩展名大小写变体（如 `.GGUF`）和常见下载工具后缀（如 `-2`、`(1)`），但最稳妥
  的仍是标准纯文件名。缺失或有歧义的分片会被拒绝（`ShardMissing` 或指向期望文件名的相关错误）；预览不会
  重命名、移动或替换任何文件。
- **`plinth` 命令和 Plinth 能找到的引擎构建。** Windows 上如果 `plinth` 不在 PATH 里，请使用随应用安装的
  命令路径；设置 → 命令行可以把它加入 PATH。不传 `--library` 时，Plinth 会使用 `PLINTH_LIBRARY` 或应用
  里保存的模型库；显式传入 `--library` 可以明确指定目标模型库。它接受的是包含 `models/` 的模型库根目录，
  不是模型文件夹本身。命令行不会创建模型库目录；如果没有选择模型库（`--library`、`PLINTH_LIBRARY` 或
  应用保存的选择），会报用法错误。

### 预览命令

把下面的模型库根目录、模型文件夹和第一片文件名替换成你自己的路径。示例故意在路径里带空格：请给路径加
引号，并保留分片序号和总片数各五位的标准命名。

```powershell
plinth run "D:\Plinth Models\models\local\My Model\My Model-00001-of-00002.gguf" --library "D:\Plinth Models" --engine llama_cpp --dry-run
```

需要结构化结果时加 `--json`（stdout 输出一个 JSON 对象，字段说明见
[cli-for-agents.md](cli-for-agents.md)）：

```powershell
plinth run "D:\Plinth Models\models\local\My Model\My Model-00001-of-00002.gguf" --library "D:\Plinth Models" --engine llama_cpp --dry-run --json
```

`--dry-run` 是 `--print-only` 的可见别名，两者给出同样的预览。Linux 上使用相同参数，把路径换成 `/`
分隔的路径和已安装的 `plinth` 命令即可。这个例子的第二片是同一文件夹里的
`My Model-00002-of-00002.gguf`。

#### 引擎选项

对于分片 GGUF，相关的 `--engine` 值是 `llama_cpp`、`polystrata`、`strata` 和 `basalt`。不传 `--engine`
时，Plinth 会按这台电脑和这个文件给出推荐顺序并打印出来；推荐顺序取决于硬件和模型家族（例如没有任何专用
引擎原地读取的模型家族会把 llama.cpp 排在第一位）。输出中会列出当前选择和推荐顺序，`--engine` 始终优先于
推荐。

对于普通 GGUF 的预览，`--engine llama_cpp` 是最简单的选择：llama.cpp 直接读取 GGUF，不做转换。
Strata 和 Basalt 的 GGUF 路线在真实启动时可能有准备或转换步骤；预览可以展示这个计划并报告 `not_ready`，
但不会执行其中任何一步。原生 `.strata` 和 `.basalt` 包不是分片 GGUF，需要使用对应的引擎；`.basalt`
包不能配合 `--engine llama_cpp` 使用。

### `--dry-run` 检查什么、不做什么

这个预览对**模型文件和模型登记**是只读的；但这不等于保证任何地方都不读、不计算哈希或不写入文件。
使用示例里已安装的 `llama.cpp` 构建时，`plinth run --dry-run` 会先执行读取和计划阶段（需要时直接读取
模型库设置，但不会创建模型库目录；打开模型并读取 GGUF 文件头和元数据；解析引擎顺序和侧输入；检查计划），
然后在网关、安全设置或运行时启动之前返回并打印预览。

- **不做什么。** 不启动引擎或网关进程；不运行 `nvidia-smi` 或其他硬件探测程序（内存和 NVIDIA 驱动库在
  当前进程内读取）；不创建运行目录或本机管理令牌；不导入或下载引擎构建；不转换或准备文件；不写模型摘要
  记录、模型设置、模型 manifest、导入 sidecar 或模型库索引；也不修改、移动、复制、重命名或删除你的模型
  文件。JSON 结果里带有 `dry_run: true` 和 `writes_nothing: true`。
- **不要过度解读 `writes_nothing`。** 预览仍会读取文件头、元数据、设置和构建信息。计划阶段还会探测
  引擎顺序和其他引擎的构建记录，所以引擎构建目录里尚未完成的构建记录日志可能被补完或回滚。其他引擎选项，
  或者缺失/发现的引擎构建，会触发额外的计划、发现或构建记录检查：这些检查可能读取或对引擎、控制端、转换器
  或 tokenizer 文件计算哈希。本页的 `--engine llama_cpp` 示例仍然不会为了哈希而读取整个模型权重，也不会写
  模型摘要记录，更不会修改你的模型文件。但不要把 `--dry-run` 当成“任何地方都没有读写、没有哈希”的保证。
- **`ready: false` 不是写入，也不是自动修复。** 请阅读文本或 JSON 输出中的 `not_ready`。常见原因包括模型库
  里还没有引擎构建（预览可能列出发现的构建并说明真实启动会导入它，但预览自己不导入），或者专用引擎还需要
  先完成准备或哈希步骤。本预览不会为了变成就绪而安装、准备或转换任何东西。缺少分片、文件不可读或不是
  GGUF、分片名格式错误，或者完全找不到可用的引擎构建，都会报错。加 `--json` 可以查看
  `dry_run`、`writes_nothing`、`ready`、`not_ready`、`engine_order`、`steps`、`derived`、
  `inputs.hashed`、`import`、`estimate` 和 `hardware`；只有 `ready` 为真时才会填写
  `command_line`、`bat` 和 `files`。
- **不会发现或登记。** 桌面端模型列表不会新增行，也不会改变任何模型列表条目；不会创建清单或 sidecar。
  导入对话框对“已在模型库内”的拒绝以及它显示的任何预览提示都保持不变；它们不会把这个预览变成导入。

#### 顶层文件计数不是模型数量

当前 main 上，库内导入预览可能显示“顶层普通文件：N 个。登记状态：未确认。”（JSON 里是
`local_model_top_level`）。N 是所选文件夹直接包含的普通文件的有界计数，包含顶层的伴随文件；不会进入
子目录，路径、链接或条目数检查回退时可能不显示这个信号。它**不是模型数量**，不能证明分片完整或已经登记，
也不会让这个模型出现在列表里。这个提示和上面的显式 `plinth run` 预览相互独立。

#### 不要把预览当成真实启动

去掉 `--dry-run` 后，命令会启动网关和引擎，**不是无写入操作**。真实启动会写入带启动文件和日志的运行目录，
记录构建能力信息，可能把发现的引擎构建导入模型库；专用引擎还可能记录输入摘要并创建准备或转换后的文件。
`--smoke` 同样是真实启动：它会启动模型、发送几条短请求然后停止。只想做预览时请使用 `--dry-run`；本页
不承诺真实启动不会改动模型库。

### 伴随文件与分片边界

- **视觉投影文件（`mmproj*.gguf`）。** 对于这种手动放入的显式布局，自动配对只在所选模型文件的直接同级
  （同一文件夹）寻找投影文件。放在 `imported/` 或父文件夹里的投影文件不会被自动配对。`plinth run` 没有
  `--mmproj` 选项；使用 `--engine llama_cpp` 时，通过 `--extra-arg` 传 `--mmproj` 或 `-mm` 会被拒绝。
  分片旁边已有的投影文件留在原处即可，预览会报告它找到的配对。
- **单独的 draft/MTP GGUF。** `plinth run` 没有 `--draft-model` 选项，也不会自动配对同级 draft 文件；
  使用 `--engine llama_cpp` 时，通过 `--extra-arg` 传 `-md`、`--model-draft` 或 `--spec-draft-model`
  会被拒绝。模型文件内部自带的 MTP 块由引擎处理；文件夹里单独的 draft 伴随文件保持原样，不承诺会被使用。
- **PLE 表（仅 Strata）。** `--ple-gguf FILE` 为 Strata 显式指定 PLE 表。文件必须包含
  `per_layer_token_embd.weight`；如果它在模型分片之外，必须是独立的纯 PLE 表。缺少最后一个分片时，显式
  指定的 PLE 表只有在 GGUF 文件头证明缺失部分只有这张 PLE 表且分片计数匹配时才能补齐，否则仍保留原来的
  缺分片拒绝。文件原地读取，不会被复制、移动或加入分片列表。其他引擎不读取它（llama.cpp 会提示该文件
  未被使用）。
- **文件夹里的其他文件。** 顶层附带文件（如 `config.json` 或 tokenizer 文件）不是分片，也不会被当成模型。
  这个预览打开哪些文件只由标准分片名、同文件夹规则和上面的侧输入决定。

### 版本说明：v0.2.0 与当前 main

分片 GGUF 的显式 `plinth run ... --dry-run` 流程（包括 `--engine llama_cpp`、上面的四个引擎名、
`--ple-gguf` 和标准分片命名规则）在 v0.2.0 发布版和当前 main 上都有。v0.2.0 已经有对库内文件夹的导入
拒绝，但还没有 main 后来的新增内容，例如可选的库内导入预览提示（包括上面的“未确认”顶层普通文件计数）
以及面向原生 `.ninfer` 包的 NInfer 命令行适配器。在 v0.2.0 上“顶层文件计数不是模型数量”那段不适用，
请使用上面的显式 `--dry-run` 命令。除特别说明的段落外，本页按当前 main 描述。

### 相关文档

- [给 Agent 和脚本使用的 plinth 命令](cli-for-agents.md)：完整 CLI 契约、退出码、`--dry-run` 字段和
  引擎选项。
- [README](../README.md)：安装、快速开始和引擎概览。
- [简体中文 README](../README.zh-CN.md)。
