# Plinth 0.1.9 发布说明 / Release notes

[English](#english) · [中文](#中文)

---

## English

### Download and checksums

- Repository: `https://github.com/Scorp1o117/plinth`
- Release: `https://github.com/Scorp1o117/plinth/releases/tag/v0.1.9`
- Windows installer: `Plinth_0.1.9_x64-setup.exe` (Windows x64, per-user install, no administrator rights)
- Linux package: `Plinth_0.1.9_amd64.deb` (Ubuntu 24.04 or newer and derivatives, x86_64; Debian 13+)
- Linux package: `Plinth_0.1.9_amd64.AppImage` (x86_64, runs without installing)
- Checksums are in the release. The installers are not code-signed; SmartScreen warns on first run on Windows.

Install it over 0.1.8 or 0.1.7 directly: settings, models, engine builds and the model library stay where they are, and
no model has to be imported or converted again because of this version. The Linux packages still need **glibc 2.39 or
newer** — Ubuntu 24.04+ and Debian 13+; Debian 12 and older are not supported by this build. There is still no macOS
build.

0.1.9 is one change of shape: an engine instance becomes a definition that lives in the library, two of them can run at
once behind one gateway, and a 0.1.7 install migrates into the first one. The desktop keeps its current single-model
flow in this version.

### Two instances at once

Two engine instances run at the same time behind one gateway, each on its own loopback port, and `/v1` is routed by the
request's `model`. A gateway that serves the definitions is started with `plinth serve --instances`; the desktop app
keeps its single-model flow in this version, and its instances are reached on their own ports (below).

- **A definition is one file per alias.** `<library>/instances/<alias>.json`, `schema: 1`, holding the alias, a model
  reference (a `sha256`, not a path), the launch parameters, `auto_load`, `keep_warm`, `restart` and `queue`. One file
  per instance, so two starts never rewrite one record: a file that cannot be parsed is listed as unusable with its
  parse error, disables that alias only, and is never rewritten or deleted. An unknown field is refused
  (`instance_invalid`) rather than dropped, so a record written by a newer Plinth is reported, not reinterpreted.
- **`plinth instance`.** `list|show|create|remove|start|stop|restart|logs|migrate`. `create` checks the alias syntax, a
  taken `alias` or `model_alias`, a model the library holds and an installed build, writes the definition, and starts
  nothing. `start|stop|restart` ask the gateway process, because the process that hosts the engine owns its child,
  port and job: with no gateway answering they say so (exit 3) and change nothing.
- **The routing map is built from the definitions.** Each instance contributes its `alias`, and its `model_alias` when
  the definition has one. `/v1` routes by the request's `model`, matched exactly on the trimmed name,
  case-insensitively; `/i/<alias>/v1` fixes the instance by the path and ignores `model`; `/v1/models` lists exactly the
  IDs that route — every ID of each instance — with `loaded` as an annotation and the engine's self-reported id as
  `engine_model`, display only, never an ID.
- **An unknown name is answered, not guessed.** A request naming an ID the map does not hold gets `404 model_not_found`
  listing the known IDs, and a missing or empty `model` falls back to `default` — to the only instance when none is
  called `default`. Matching is exact: no prefix, no glob, no fuzzy match. Two hand-edited records claiming one ID are
  `409 instance_alias_conflict`, that ID is dropped from the map and the listing, and both instances' other IDs keep
  routing.
- **The single-model era's name keeps working.** A library that holds exactly one instance answers an unknown explicit name
  with that instance, recorded in the access log as a compatibility route; creating a second instance ends that mode
  deliberately, because a name then has two possible meanings.

### Publish gate and card binding

- **`running` means three answers, in order.** An instance is published only after the health answer, a proven port
  ownership and, when the engine asks for one, the warmup. Ownership is the kernel's own answer about who listens on the
  assigned port (`GetExtendedTcpTable` on Windows, `/proc/net/tcp*` on Linux), compared against the child's job or
  process group; the warmup request the contract declares is sent after that. A 200 on the port is not proof: something
  else answering there is indistinguishable from readiness.
- **An unproven port is retried once, then the start fails.** `instance_port_unowned`, no route published, the tree
  taken down and the reservation released; the other instance keeps its route, port and queue.
- **A start asks the build's own device set and passes its `--device` argument.** When `launch.devices` names cards,
  the start runs the build's `--help` and `--list-devices` through the contract's probe runner once and caches the
  answers for that build file, so two instances with different `devices` get different `--device` arguments and sit on
  the cards their records name. An explicit set is never replaced by `auto`; a build that cannot answer still starts
  with no `--device`, and the log names the unknown answer.

### Lifecycle

- **Stop is the engine's plan, then the tree, then the port.** `stop` performs the engine's own graceful plan when the
  contract declares one (an HTTP request, or one line on the piped stdin), waits its deadline, then takes the whole
  job/process group down, confirms the job is empty, and only then releases the port and the model's file locks.
  `stop.txt` and the per-instance log say which path was used. A stop whose processes do not exit is `failed` with
  `cleanup` and keeps the model locked, because a retry cannot work until the job is empty.
- **A crash is recorded, and a restart is a field.** The engine's own last error line and exit code are kept verbatim,
  with the run folder. `restart.mode` is a field of the definition, default `no`; with `on_failure` the **same** launch
  restarts with backoff (`5, 20, 60` seconds, the last repeating) and attempts capped. A deliberate stop never
  restarts, no restart changes a launch parameter, and giving up is `instance_restart_exhausted` with the engine's line.
- **A failed start keeps the engine's words.** A start that cannot publish takes its tree down, releases the port and
  writes the reason onto the instance record: the engine's own last error line (4 KiB cap, selected the way a crash's
  line is) plus the attempt's run folder, so `plinth instance show`/`list` can say why. A reason Plinth worded itself —
  a ready timeout, an unproven port, a cleanup refusal — leaves the line empty rather than putting Plinth's words there.

### Model identity

- **The record names a hash, not a path.** A start resolves the recorded `sha256` in this order: the content store, then
  the file `model.library_id` names checked against the digest record (`derived/.model-digests.json`), then one hashing
  pass that also writes the digest. `library_id` only locates a candidate and names it in logs; it never becomes an
  identity.
- **A replaced file is a mismatch, not a new model.** A file whose content is not the recorded hash is
  `instance_model_mismatch` before any child exists: the instance is not started, nothing is rewritten, and both
  digests are shown. The record is never re-pointed at the file that is there.
- **A record without a hash hashes once.** A definition written by `plinth instance migrate --no-hash` has nothing to
  compare yet, so its first start hashes the file it resolves, writes that hash into the record and enforces it from
  then on.

### 0.1.7 stays compatible

- **The migration writes `default`, once.** On the first start after the update the current model becomes
  `<library>/instances/default.json`: `settings.json`, `desktop-ui.json` and `autoload.json` are copied into
  `<library>/instances/backup-<stamp>/` first, and the presence of `default.json` is the whole test — a second run
  writes nothing. No 0.1.x file is edited, moved or deleted, including `current_model`. The app's migration writes the
  record without a hash so a start-up does not read a large model; the instance's first start fills it in.
- **The old client name is a real ID.** `model_alias` is what 0.1.7 put in the endpoint alias — the profile's alias,
  else the model name — so an existing client's `model` keeps matching by the ordinary routing rule rather than by the
  compatibility one.
- **The 0.1.7 routes drive `default`.** `/plinth/v1/models/load` and `/plinth/v1/stop` keep their request and answer
  shapes and stop/start `default`; `/health` and `/plinth/status` keep `backend` with its exact 0.1.7 shape and gain
  `instances`.
- **With no definition nothing changed.** A gateway serving no definitions answers `/v1` as before
  (`503 no_model_running`), and `plinth serve` without `--instances` is the 0.1.7 single-model gateway, unchanged.
  Nothing to migrate is a normal outcome (`instance_migration_skipped`) and says its reason.

### The Instances page (运行管理)

- The page (`#/instances`, second in the rail between the workspace and the models) lists every definition in the
  library: the alias, the engine build and its version, the model, the state, the port, and the last line the engine
  said on the way out. It starts, stops and restarts one, and shows the log tail and the run folder with "show in
  folder". An action that does not apply is marked disabled and says why when pressed, instead of doing nothing.
- It does not create or remove instances yet. The empty state says definitions are written with the `plinth instance`
  command line today, and offers that command to copy.
- **Desktop chat still uses the workspace model.** In this version the app's `/v1` keeps serving the one model the
  Studio started; the page says so in its unified-API band instead of implying the aliases answer there. An instance
  started from this page listens on its own loopback port (`http://127.0.0.1:<port>/v1`), so API and CLI clients reach
  it there. Routing `/v1` by `model` and serving `/i/<alias>/v1` is what a gateway started with `plinth serve
  --instances` does. The workspace start moves onto the registry in the next version.

### Per-model launch parameters (issue #219)

- **One editable launch file per model.** `<data dir>/params/<owner>/<repo>/<revision>/<file>.gguf.launch.json`,
  `schemaVersion: 1`, holding the same fields a saved launch profile holds. The model library is never written to.
  The exact path, format and rules are in `docs/params-file-0.1.9.md`.
- **The file drives the next start.** A start with no named profile reads it (`profile: "params-file"`); a named
  profile is an explicit choice and wins. A file whose engine differs from the engine being started is refused with
  both names rather than started with other options.
- **Disk is the source of truth, and an external edit is a conflict.** The editor sends the fingerprint it read; a
  file changed outside Plinth answers `params_file_conflict` with the disk version, and the person chooses the disk
  version, their own version, or cancels. Reset and reload follow the same rule; nothing is silently overwritten.
- **A real catalog, typed controls, two levels.** `GET /params/catalog` says which options the engine really has.
  llama.cpp gets the full catalog (context, layers, experts in RAM, cards, cache type, Flash Attention, batch, threads,
  requests at once, drafting, projector in RAM); Strata, PolyStrata and Basalt get only the options their adapters read,
  and a control an engine has no option for is disabled with the reason, never invented. `extra_args` stays the
  fallback; a raw flag that duplicates a control blocks saving until one side is chosen.
- **One editor, several doors.** `#/models/params/<model id>` from the model library, Studio's current model, a
  running instance and Prepare; `#/prepare/config`, `#/tuning` and `#/workspace/tuning` keep working. Controls are
  grouped and searchable, the context length and the preset are the first thing on the page, and the launch file,
  reset and command preview sit behind one labelled `Advanced` fold with a shortcut in the page head.
- **Opening another model's parameters changes nothing.** The page is scoped to the model in its own address and
  never rewrites the app's current model, abandons a download or touches the engine; the id (repo, revision, file)
  is the identity in the title, the launch file, the command preview, the saved JSON and the start request, and a
  pinned revision's quantization is never swapped for a sibling's.
- **A running model is never restarted from the editor.** The bar offers "save for the next start", names the port
  the model serves on, and links to the Instances page where the restart is the person's own move; `Save and start`
  is only offered when nothing is running. A blocked save says why (a file changed outside Plinth, or extra
  arguments that duplicate a control), keeps a `Resolve the conflict` action in the head and in the bar, and never
  shows the green "Saved" state — there is no hot apply.
- **Not in this change:** the model download manager/page (its own workstream), a file watcher, and automatic
  migration of `settings.json` presets into launch files.

### Fixed along the way

- **One `engine.json` reader (issue #179).** Two shapes live in one library: the multi-part record a Strata,
  PolyStrata or Basalt install writes, and llama.cpp's own release record, which has no `server_exe`, no `bin_dir` and
  no `components`. `installed_builds` read only the multi-part shape, so in a library Plinth had just put a llama.cpp
  build into, it answered nothing: `plinth instance create --engine llama_cpp` refused with `no_build` for a build
  `plinth engine list` and `plinth run --dry-run` named, and the migration saw no build either. It now asks llama.cpp
  for its own builds and keeps the multi-part reader for the other engines, for the CLI, the migration and the desktop
  alike.
- **A start binds the cards its record names.** The contract bridge builds a launch from a preview that reads only
  probe answers already written down for the build file, and nothing had asked for them: an instance created with
  `devices: "0"` started with no `--device`, and llama.cpp took every card it saw. A start now asks the build's own
  device set first, as the publish-gate section describes. Both were found by the two-instance acceptance run.
- **The signed engine list is real now.** `PINNED_KEYS` holds the project's release key `A7C4E2D19B6F3058`, not the
  test key, and `engine-manifest.json` sequence 1 is published under the `engine-manifest` release tag: 31 files of
  llama.cpp `b12971`, Strata `0.1.77`/`0.1.76`/`0.1.74`, PolyStrata `0.1.66` and Basalt `v0.7.1`, each size and
  SHA-256 checked against the compiled pin and against the GitHub release API's own digest before it was signed. The
  repository's fixtures keep their own test key (`8B4C0D1E2F3A4B5C`), and a test fails if the two keys ever become the
  same key.

### Known limitations

- **A small CUDA context can stay on device 0.** Each engine may keep one on device 0 even when its model sits on
  another card. The model's bytes are on the card the record names; this is not full process isolation and these notes
  do not claim it.
- **Only llama.cpp is served through the engine contract.** An instance of another engine is refused with
  `engine_unavailable` in this version; Strata, PolyStrata and Basalt still start through their own paths.
- **No N-instance scheduling.** Two instances are what this version is built and tested for. Nothing schedules
  instances against each other, refuses a start on a memory estimate, or stops one to make room for another.
- **No create or remove in the page.** Definitions are written with `plinth instance create` and removed with
  `plinth instance remove`, which never stops a running instance to delete it.
- **The desktop's own chat is not routed to instances yet.** Its `/v1` still serves the workspace model; instances are
  for API and CLI clients.

### Upgrade

- **The Windows installer updates in place as before.** Settings, models, engine builds and the model library stay where
  they are, and no model has to be imported or converted again.
- **The migration runs on the first start after the update**, once, with the backup copies first.
  `plinth instance migrate` does the same from a script, and `--no-hash` defers the one hashing pass on a large model.

---

## 中文

### 下载与校验

- 仓库：`https://github.com/Scorp1o117/plinth`
- 发布页：`https://github.com/Scorp1o117/plinth/releases/tag/v0.1.9`
- Windows 安装包：`Plinth_0.1.9_x64-setup.exe`（Windows x64，按当前用户安装，不需要管理员权限）
- Linux 包：`Plinth_0.1.9_amd64.deb`（Ubuntu 24.04 及更新版本与其衍生版，x86_64；Debian 13+）
- Linux 包：`Plinth_0.1.9_amd64.AppImage`（x86_64，免安装直接运行）
- 校验和在发布页里。安装包没有代码签名，Windows 首次运行会弹出 SmartScreen 警告。

可以直接覆盖 0.1.8 或 0.1.7 安装：设置、模型、引擎构建和模型库都留在原处，这个版本不会让任何模型重新导入或重新转换。Linux 包仍然
需要 **glibc 2.39 或更新**——Ubuntu 24.04+ 和 Debian 13+；Debian 12 及更早的版本跑不了这个构建。仍然没有 macOS 版本。

0.1.9 只改了一件形状上的事：引擎实例变成一份放在模型库里的定义，两份定义可以同时在一个网关后面跑起来，而 0.1.7 的安装会迁移成其中
的第一份。桌面端这个版本仍然保持原来的单模型流程。

### 同时运行两个实例

两个引擎实例同时跑在一个网关后面，各自占一个回环端口，`/v1` 按请求里的 `model` 分流。服务这些定义的网关用 `plinth serve --instances`
启动；桌面端这个版本仍是单模型流程，它启动的实例由客户端直接连各自端口访问（见下文）。

- **一份定义就是一个别名一个文件。** `<library>/instances/<alias>.json`，`schema: 1`，写别名、模型引用（`sha256`，不是路径）、
  启动参数、`auto_load`、`keep_warm`、`restart` 和 `queue`。一个实例一个文件，所以两次启动不会互相改写同一条记录：读不出来的文件会
  带着解析错误被列为不可用，只让那一个别名失效，永远不会被改写或删除。不认识的字段会被拒绝（`instance_invalid`）而不是丢掉，所以
  新版本 Plinth 写的记录会被报告出来，而不是被重新解释。
- **`plinth instance`。** `list|show|create|remove|start|stop|restart|logs|migrate`。`create` 会检查别名格式、`alias` 或
  `model_alias` 是否已被占用、模型库里是否有这个模型、以及是否装了对应的构建，然后写定义，不启动任何东西。`start|stop|restart`
  问的是网关进程，因为引擎的子进程、端口和作业都属于它：没有网关应答时会明说（退出码 3），不改动任何东西。
- **路由表由这些定义构成。** 每个实例贡献它的 `alias`，定义里写了 `model_alias` 时再加上那一个。`/v1` 按请求里的 `model`
  分流，去掉首尾空白后按大小写不敏感的精确匹配；`/i/<alias>/v1` 由路径定住实例、忽略 `model`；`/v1/models` 只列出真能路由的
  ID——每个实例自己的每一个——`loaded` 只是注解，引擎自己报的 id 是 `engine_model`，只用于显示，永远不是 ID。
- **不认识的名字会被如实回答，不会被猜。** 请求里点了一个路由表没有的 ID，会得到 `404 model_not_found` 并列出已知的 ID；`model`
  缺失或为空则回落到 `default`——没有叫 `default` 的定义时就交给唯一的那一个。匹配是精确的：没有前缀、没有通配、没有模糊匹配。
  两份手改过的记录抢同一个 ID 时是 `409 instance_alias_conflict`，那个 ID 会从路由表和列表里被去掉，两个实例的其他 ID 照常路由。
- **单模型时代的名字继续可用。** 模型库里正好只有一个实例时，一个未知的明确名字会交给那个实例，访问日志里记为兼容路由；建第二个
  实例会主动结束这个模式，因为那时同一个名字有了两种含义。

### 发布闸门与显卡绑定

- **`running` 意味着三个回答，按顺序来。** 实例只有在健康回答、被证实的端口归属，以及引擎要求预热时的预热之后才会发布。归属
  是内核自己的回答——分配的端口上到底是谁在监听（Windows 上用 `GetExtendedTcpTable`，Linux 上读 `/proc/net/tcp*`）——再和子进程
  的作业或进程组比对，之后才发契约声明的预热请求。端口上有个 200 不是证据：别的东西在那个端口应答，和引擎就绪是分不出来的。
- **证不了的端口只重试一次，然后就失败。** `instance_port_unowned`，不发布任何路由，进程树被收掉、预留被释放；另一个实例的路由、
  端口和队列完全不受影响。
- **启动会问构建自己的设备集合，并传它的 `--device` 参数。** 定义的 `launch.devices` 点了卡时，启动会先通过契约的探测运行器跑一次
  构建的 `--help` 和 `--list-devices`，把答案按构建文件缓存下来，于是两个 `devices` 不同的实例会拿到不同的 `--device` 参数、坐在
  各自记录点明的卡上。明确指定的集合永远不会被换回 `auto`；问不出答案的构建照样启动，只是不传 `--device`，日志里写明拿到的是未知
  回答。

### 生命周期

- **停止是引擎自己的方案，然后才是进程树，最后才是端口。** 契约声明了停止方案时（一个 HTTP 请求，或者管道 stdin 上的一行），`stop`
  先执行它、等它的期限，然后把整个作业/进程组收掉，确认作业已空，最后才释放端口和模型的文件锁。`stop.txt` 和该实例的日志会写明
  走的是哪条路径。进程不退出的停止是带 `cleanup` 的 `failed`，模型继续被锁着，因为作业没空之前重试是不可能成功的。
- **崩溃会被记录，重启是记录里的一个字段。** 引擎自己最后那行错误和退出码会被原样留下，连同运行目录。`restart.mode` 是定义里的
  字段，默认 `no`；选 `on_failure` 时**同一次**启动按退避重来（`5, 20, 60` 秒，最后一个重复）并且次数有上限。主动停止永远不会
  重启，任何重启都不改启动参数，放弃时是 `instance_restart_exhausted` 并附上引擎自己的那行话。
- **失败的启动保留引擎自己的话。** 发布不出去的启动会收掉进程树、释放端口，并把原因写进实例记录：引擎自己最后那行错误（4 KiB
  上限，挑法和崩溃那行一样）加上这次尝试的运行目录，所以 `plinth instance show`/`list` 说得清为什么。由 Plinth 自己措辞的原因
  ——就绪超时、证不了的端口、清理被拒——会让这一行留空，而不是把 Plinth 的话写进引擎的位置。

### 模型身份

- **记录写的是哈希，不是路径。** 启动按这个顺序解析记录里的 `sha256`：内容库，然后是 `model.library_id` 点名的文件对照摘要记录
  （`derived/.model-digests.json`），再然后是一次哈希（同时把摘要写下来）。`library_id` 只用来找到候选文件、在日志里指认它，永远
  不会变成身份。
- **换掉的文件是不匹配，不是新模型。** 内容不是记录里的哈希，就是任何子进程出现之前的 `instance_model_mismatch`：实例不启动，
  什么都不改写，两个摘要都摆出来。记录永远不会被改指向现场那个文件。
- **没有哈希的记录只哈希一次。** `plinth instance migrate --no-hash` 写的定义还没有东西可比，所以它的第一次启动会哈希它解析到的
  文件、把哈希写进记录，从那时起就按它执行。

### 0.1.7 保持兼容

- **迁移只写一次 `default`。** 更新后的第一次启动里，当前模型变成 `<library>/instances/default.json`：`settings.json`、
  `desktop-ui.json` 和 `autoload.json` 先被复制到 `<library>/instances/backup-<stamp>/`，而 `default.json` 在不在就是全部的判断
  ——第二次运行什么都不写。没有任何 0.1.x 文件被编辑、搬动或删除，`current_model` 也不例外。应用的迁移写的是没有哈希的记录，免得
  一次启动去读一个大模型；该实例的第一次启动会把哈希补上。
- **旧客户端的名字是一个真正的 ID。** `model_alias` 就是 0.1.7 放进端点别名里的那个名字——配置里的别名，没有就是模型名——所以
  现有客户端里的 `model` 走的是普通路由规则，而不是兼容规则。
- **0.1.7 的两组路由仍然只驱动 `default`。** `/plinth/v1/models/load` 和 `/plinth/v1/stop` 保持原来的请求和回答形状，停止/启动
  `default`；`/health` 和 `/plinth/status` 保留形状完全不变的 `backend`，并新增 `instances`。
- **没有定义时什么都没变。** 没有服务任何定义的网关，`/v1` 回答和以前一样（`503 no_model_running`），而不带 `--instances` 的
  `plinth serve` 就是原来那个单模型网关。没有可迁移的东西是正常结果（`instance_migration_skipped`），并且会写明原因。

### 运行管理页面

- 页面（`#/instances`，导航栏里排在工作区和模型页之间）列出模型库里的每一份定义：别名、引擎构建和它的版本、模型、状态、端口，以及
  引擎退出前说的最后一行。可以启动、停止、重启其中一个，并显示日志尾部和运行目录，带「在文件夹里显示」。用不上的操作会被标为不可用，
  按下时会说明原因，而不是点了没反应。
- 它还不创建、也不删除实例。空状态说明今天定义是用 `plinth instance` 命令行写的，并把那条命令提供出来复制。
- **桌面端的聊天仍然用工作区的那个模型。** 这个版本里应用的 `/v1` 继续服务工作台启动的那一个模型；页面在自己的统一接口区块里
  明说这件事，而不是暗示别名也在那里应答。从这个页面启动的实例监听自己的回环端口（`http://127.0.0.1:<端口>/v1`），API 和 CLI
  客户端就连到那里。按 `model` 分流 `/v1`、提供 `/i/<alias>/v1` 的，是用 `plinth serve --instances` 启动的那个网关。工作区的启动
  在下一个版本才搬到注册表上。

### 每个模型的启动参数（issue #219）

- **每个模型一个可编辑的启动文件。** 位置是 `<数据目录>/params/<owner>/<repo>/<revision>/<file>.gguf.launch.json`，
  带 `schemaVersion: 1`，字段与已保存的启动配置相同。模型库本身不会被写入。确切路径、格式和规则见
  `docs/params-file-0.1.9.md`。
- **文件驱动下一次启动。** 没有指定命名配置的启动会读取它（`profile: "params-file"`）；显式指定的命名配置优先。
  文件里的引擎和这次启动的引擎不一致时，用双方的名字拒绝启动，而不是悄悄换一组选项。
- **磁盘是事实源，外部修改就是冲突。** 编辑器保存时带上读取到的指纹；文件在 Plinth 之外被改动会得到
  `params_file_conflict` 并附带磁盘版本，由人选择使用磁盘版本、保留自己的版本或取消。重置和重新载入遵循同一规则，
  不会静默覆盖。
- **真实目录、类型化控件、最多两层。** `GET /params/catalog` 说明引擎真正有哪些选项。llama.cpp 有完整目录
  （上下文、层数、专家权重、显卡、缓存精度、Flash Attention、批次、线程、并发请求、推测解码、投影器位置）；Strata、
  PolyStrata 和 Basalt 只提供适配器真正读取的选项，引擎没有的控件会禁用并说明原因，绝不凭空发明参数。
  `extra_args` 仍是回退；和控件重复的原始参数会阻止保存，直到选定一侧。
- **一个编辑器，多个入口。** 从模型库、工作台当前模型、运行中的实例和准备页都能进入
  `#/models/params/<模型 id>`；`#/prepare/config`、`#/tuning`、`#/workspace/tuning` 继续可用。控件按组展示并可搜索，
  上下文长度和预设是页面上最先看到的两项，启动文件、恢复默认和命令预览收进一个标注清楚的「高级」折叠，
  页头还有直达入口。
- **打开别的模型的参数页什么都不改。** 页面只认自己地址里的那个模型，不会改写当前模型、不会中断下载、也不会碰引擎；
  标题、启动文件、命令预览、保存的 JSON 和启动请求用的是同一个 id（repo、revision、文件），固定 revision 的量化和
  它的兄弟量化绝不会互换。
- **运行中的模型不会从这个页面被重启。** 底栏提供「保存到下次启动」，说明模型所在端口，并链接到运行管理，
  重启由人自己在那里操作；只有没在运行时才出现「保存并启动」。保存被阻止时会说明原因（文件在 Plinth 之外被改，
  或额外参数和控件重复），页头和底栏都保留「处理冲突」，并且绝不显示绿色的已保存状态，不声称热更新。
- **本次不包含：** 模型下载管理器和下载页（属于另一条工作线）、文件监听，以及把 `settings.json` 里的预设自动迁移成
  启动文件。

### 顺带修好的

- **只有一个 `engine.json` 读取器（issue #179）。** 一个模型库里存在两种形状：Strata、PolyStrata 或 Basalt 安装写的多部分记录，
  以及 llama.cpp 自己的发布记录——后者没有 `server_exe`、没有 `bin_dir`、没有 `components`。`installed_builds` 只认多部分那一种，
  所以在 Plinth 自己刚放进一个 llama.cpp 构建的模型库里，它回答的是空：`plinth engine list` 和 `plinth run --dry-run` 点名的
  构建，`plinth instance create --engine llama_cpp` 却以 `no_build` 拒绝，迁移也看不到任何构建。现在 llama.cpp 去问它自己的构建，
  其他引擎仍走多部分读取器，CLI、迁移和桌面端读到的是同一份列表。
- **启动会绑定记录点名的卡。** 契约桥的启动是从一份预览生成的，而预览只读已经为那个构建文件写下来的探测答案——可从来没有人去问过。
  于是一个用 `devices: "0"` 建出来的实例启动时没有 `--device`，llama.cpp 把它看得见的每一张卡都吃掉了。现在启动会先问构建自己的
  设备集合，见上文发布闸门一节。这两件事都是双实例验收跑出来的。
- **签名引擎清单现在是真的了。** `PINNED_KEYS` 里放的是项目的发布密钥 `A7C4E2D19B6F3058`，不是测试密钥；`engine-manifest.json`
  第 1 号已经发布在 `engine-manifest` 这个发布标签下：llama.cpp `b12971`、Strata `0.1.77`/`0.1.76`/`0.1.74`、PolyStrata
  `0.1.66` 和 Basalt `v0.7.1` 共 31 个文件，每个的大小和 SHA-256 在签名之前都对照过编译进二进制里的固定值和 GitHub 发布接口
  自己公布的摘要。仓库里的固定样本仍用自己的测试密钥（`8B4C0D1E2F3A4B5C`），两把密钥一旦变成同一把，测试就会失败。

### 已知限制

- **一张小 CUDA 上下文可能留在 0 号卡上。** 即使模型坐在别的卡上，每个引擎也可能在 0 号卡上保留一份很小的上下文。模型的字节在记录
  点名的那张卡上；这不是完整的进程隔离，这些说明也不这么声称。
- **这个版本只有 llama.cpp 走引擎契约。** 别的引擎的实例会被以 `engine_unavailable` 拒绝；Strata、PolyStrata 和 Basalt 仍然走
  它们各自的启动路径。
- **没有 N 实例调度。** 这个版本是按两个实例做的、也是按两个实例测的。没有任何东西在实例之间做调度、按内存估算拒绝启动，或者停掉
  一个来给另一个腾地方。
- **页面里不能创建、也不能删除。** 定义用 `plinth instance create` 写、用 `plinth instance remove` 删；删的时候永远不会为了删除
  而先停掉一个正在跑的实例。
- **桌面端自己的聊天还没有接到实例上。** 它的 `/v1` 仍然服务工作区的模型；实例是给 API 和 CLI 客户端用的。

### 升级

- **Windows 安装包照旧原地更新。** 设置、模型、引擎构建和模型库都留在原处，没有模型需要重新导入或重新转换。
- **迁移在更新后的第一次启动跑**，只跑一次，先把备份复制好。`plinth instance migrate` 从脚本里做同一件事，`--no-hash` 把大模型
  那一次哈希推迟。
