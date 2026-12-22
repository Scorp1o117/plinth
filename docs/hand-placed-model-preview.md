# Hand-placed split GGUF: a read-only preview with an explicit path / 手动放入的分片 GGUF：只读预览

This page is for a split GGUF whose files you put by hand inside your Plinth library, for example
`<library>\models\local\<model>\<model>-00001-of-00002.gguf`. The desktop model list and the import dialog
use Plinth's own library layout: a file placed directly under `models/local/<model>/` may not appear in
the desktop list, and adding its folder from the app is refused because the folder is already inside the
library. This procedure does not change that. It opens the file by its **explicit path** and shows what
Plinth would do with it; it does not make the library discover or register the model.

The preview itself is read-only. It does not add a model row, manifest, sidecar, model settings or library
index, and it does not move, copy, rename, modify or delete the model files. The model remains unregistered,
so you still pass the path explicitly the next time you preview it.

## What you need

- **The first part of the split**, for example `MyModel-00001-of-00002.gguf`, at a path you know. Plinth's
  command line accepts the first part of a split model; it resolves the remaining parts itself.
- **Standard split names in one folder.** The standard names are
  `name-00001-of-00002.gguf`, `name-00002-of-00002.gguf`, ... (five-digit part number and five-digit total,
  `.gguf` extension). Every part must be in the same folder as the part you name. Plinth does not look in
  `imported/` or another subfolder for a missing part. It tolerates a unique extension-case variant such as
  `.GGUF` and common downloader suffixes such as `-2` or `(1)`, but the plain names are the reliable form. A
  missing or ambiguous part is refused with `ShardMissing` (or a related error naming the expected file);
  the preview never renames, moves or substitutes a file.
- **The `plinth` command and an engine build Plinth can see.** On Windows, if `plinth` is not on your PATH,
  use the command installed with the app; Settings → Command line can add it to PATH. If you do not pass
  `--library`, Plinth uses `PLINTH_LIBRARY` or the library saved in the app. Passing `--library` makes the
  target library explicit; it takes the library root (the folder that contains `models/`), not the model
  folder itself.

## Preview command

Substitute your own library folder, model folder and first-shard filename. Quote paths that contain spaces.

```powershell
plinth run "D:\Plinth\models\local\MyModel\MyModel-00001-of-00002.gguf" --library "D:\Plinth" --engine llama_cpp --dry-run
```

Add `--json` for the structured result (one JSON object on stdout, as described in
[cli-for-agents.md](cli-for-agents.md)):

```powershell
plinth run "D:\Plinth\models\local\MyModel\MyModel-00001-of-00002.gguf" --library "D:\Plinth" --engine llama_cpp --dry-run --json
```

`--dry-run` is a visible alias of `--print-only`; either flag gives the same read-only preview. On Linux
use the same arguments with `/` paths and the installed `plinth` command.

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

`--dry-run` opens the selected model and its standard neighboring shards, reads their GGUF headers and
metadata, resolves the engine order and available side inputs, and computes the estimate and plan. It
then reports the command line Plinth would use when `ready` is true, or explains what is missing in
`not_ready` when it is not.

- **It writes nothing.** No model files or folders are created, changed, moved, copied, renamed or deleted;
  no engine build is downloaded or imported; no engine program or gateway is started; no `nvidia-smi` or
  other hardware probe program is run (memory and the NVIDIA driver library are read in-process); no full
  model file is read to hash it; no digest record, conversion, prepared file, derived folder, run folder,
  settings file, manifest, sidecar or library index is written.
- **It does read headers and metadata.** Missing parts, an unreadable or non-GGUF file, a malformed split
  name, or no engine build available at all produces an error. Warnings about an engine's verification set
  or an unverified model are advisory; the real engine decides at load time.
- **`ready: false` is not a file write or an automatic repair.** Read `not_ready` in the text or JSON output.
  Common reasons are that the library has no engine build yet (the preview may name a build a real start
  would import, but imports nothing), or that a specialist engine needs a preparation/hash step first. This
  preview does not install, prepare or convert anything to make itself ready. Add `--json` to inspect
  `dry_run`, `writes_nothing`, `ready`, `not_ready`, `engine_order`, `steps`, `derived`, `inputs.hashed`,
  `import`, `estimate` and `hardware`; `command_line`, `bat` and `files` are filled only when `ready` is true.
- **It does not make the library discover or register the model.** No row is added to the desktop list,
  no manifest or sidecar is created, and no model settings are saved. The import dialog's inside-library
  refusal and its existing preview hints are unchanged; they do not turn this preview into an import.

### Do not confuse the preview with a real start

Removing `--dry-run` starts the gateway and engine and is **not** a write-free operation. A real start
writes a run folder with launch files and logs, records capability information for the build, can import a
discovered engine build into the library, and specialist engines can record input digests and create
prepared or converted files. `--smoke` is also a real start: it starts the model, sends short requests and
stops. Use `--dry-run` when you only want the read-only check; this page makes no promise that a real start
leaves the library untouched.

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
会怎样处理它，**不会让模型库自动发现或登记这个模型**。

预览本身是只读的：不会新增模型行、清单、sidecar、模型设置或模型库索引，也不会移动、复制、重命名、修改或删除
模型文件。预览之后模型仍是未登记状态，下次预览仍需显式传入路径。

### 需要准备什么

- **分片的第一片**，例如 `MyModel-00001-of-00002.gguf`，以及它所在的完整路径。命令行接受分片模型的第一片，
  并会自行解析其余分片。
- **所有分片使用标准命名并放在同一个文件夹。** 标准名是
  `name-00001-of-00002.gguf`、`name-00002-of-00002.gguf`……（分片序号和总片数各五位数字，扩展名
  `.gguf`）。每一片都必须和你在命令行指定的那一片位于同一文件夹。Plinth 不会去 `imported/` 或其他子文件夹
  寻找缺失的分片。它容忍唯一的扩展名大小写变体（如 `.GGUF`）和常见下载工具后缀（如 `-2`、`(1)`），但最稳妥
  的仍是标准纯文件名。缺失或有歧义的分片会被拒绝（`ShardMissing` 或指向期望文件名的相关错误）；预览不会
  重命名、移动或替换任何文件。
- **`plinth` 命令和 Plinth 能找到的引擎构建。** Windows 上如果 `plinth` 不在 PATH 里，请使用随应用安装的
  命令路径；设置 → 命令行可以把它加入 PATH。不传 `--library` 时，Plinth 会使用 `PLINTH_LIBRARY` 或应用
  里保存的模型库；显式传入 `--library` 可以明确指定目标模型库，它接受的是包含 `models/` 的模型库根目录，
  不是模型文件夹本身。

### 预览命令

把下面的模型库目录、模型文件夹和第一片文件名替换成你自己的路径。路径中有空格时请加引号。

```powershell
plinth run "D:\Plinth\models\local\MyModel\MyModel-00001-of-00002.gguf" --library "D:\Plinth" --engine llama_cpp --dry-run
```

需要结构化结果时加 `--json`（stdout 输出一个 JSON 对象，字段说明见
[cli-for-agents.md](cli-for-agents.md)）：

```powershell
plinth run "D:\Plinth\models\local\MyModel\MyModel-00001-of-00002.gguf" --library "D:\Plinth" --engine llama_cpp --dry-run --json
```

`--dry-run` 是 `--print-only` 的可见别名，两者给出同样的只读预览。Linux 上使用相同参数，把路径换成 `/`
分隔的路径和已安装的 `plinth` 命令即可。

#### 引擎选项

对于分片 GGUF，相关的 `--engine` 值是 `llama_cpp`、`polystrata`、`strata` 和 `basalt`。不传 `--engine`
时，Plinth 会按这台电脑和这个文件给出推荐顺序并打印出来；推荐顺序取决于硬件和模型家族（例如没有任何专用
引擎原地读取的模型家族会把 llama.cpp 排在第一位）。输出中会列出当前选择和推荐顺序，`--engine` 始终优先于
推荐。

对于普通 GGUF 的只读预览，`--engine llama_cpp` 是最简单的选择：llama.cpp 直接读取 GGUF，不做转换。
Strata 和 Basalt 的 GGUF 路线在真实启动时可能有准备或转换步骤；预览可以展示这个计划并报告 `not_ready`，
但不会执行其中任何一步。原生 `.strata` 和 `.basalt` 包不是分片 GGUF，需要使用对应的引擎；`.basalt`
包不能配合 `--engine llama_cpp` 使用。

### `--dry-run` 检查什么、不做什么

`--dry-run` 会打开所选模型及其标准命名的相邻分片，读取 GGUF 文件头和元数据，解析引擎顺序和可用侧输入，
计算估算和计划；当 `ready` 为真时输出 Plinth 会使用的命令行，未就绪时在 `not_ready` 里说明缺什么。

- **不写任何东西。** 不创建、修改、移动、复制、重命名或删除模型文件或文件夹；不下载或导入引擎构建；不启动
  引擎程序或网关；不运行 `nvidia-smi` 或其他硬件探测程序（内存和 NVIDIA 驱动库在本进程内读取）；不读取
  整个模型文件做哈希；不写摘要记录、转换产物、准备文件、派生目录、运行目录、设置文件、清单、sidecar 或
  模型库索引。
- **会读取文件头和元数据。** 缺少分片、文件不可读或不是 GGUF、分片名格式错误，或者完全找不到可用的引擎构建，
  都会报错。关于引擎验证文件集或未验证模型的警告只是提示，真实加载时由引擎决定。
- **`ready: false` 不是写入，也不是自动修复。** 请阅读文本或 JSON 输出中的 `not_ready`。常见原因包括模型库
  里还没有引擎构建（预览可能列出真实启动会导入的构建，但预览自己不导入），或者专用引擎还需要先完成准备或
  哈希步骤。本预览不会为了变成就绪而安装、准备或转换任何东西。加 `--json` 可以查看
  `dry_run`、`writes_nothing`、`ready`、`not_ready`、`engine_order`、`steps`、`derived`、
  `inputs.hashed`、`import`、`estimate` 和 `hardware`；只有 `ready` 为真时才会填写
  `command_line`、`bat` 和 `files`。
- **不会让模型库自动发现或登记模型。** 桌面端模型列表不会新增行，不会创建清单或 sidecar，也不会保存模型
  设置。导入对话框对“已在模型库内”的拒绝以及已有预览提示都保持不变；它们不会把这个预览变成导入。

#### 不要把预览当成真实启动

去掉 `--dry-run` 后，命令会启动网关和引擎，**不是无写入操作**。真实启动会写入带启动文件和日志的运行目录，
记录构建能力信息，可能把发现的引擎构建导入模型库；专用引擎还可能记录输入摘要并创建准备或转换后的文件。
`--smoke` 同样是真实启动：它会启动模型、发送几条短请求然后停止。只想做只读检查时请使用 `--dry-run`；本页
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

### 相关文档

- [给 Agent 和脚本使用的 plinth 命令](cli-for-agents.md)：完整 CLI 契约、退出码、`--dry-run` 字段和
  引擎选项。
- [README](../README.md)：安装、快速开始和引擎概览。
- [简体中文 README](../README.zh-CN.md)。
