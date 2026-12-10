# Plinth 0.1.7 发布说明 / Release notes

[English](#english) · [中文](#中文)

---

## English

### Download and checksums

- Repository: `https://github.com/Scorp1o117/plinth`
- Release: `https://github.com/Scorp1o117/plinth/releases/tag/v0.1.7`
- Windows installer: `Plinth_0.1.7_x64-setup.exe` (Windows x64, per-user install, no administrator rights)
- Linux package: `Plinth_0.1.7_amd64.deb` (Ubuntu 24.04 or newer and derivatives, x86_64; Debian 13+)
- Linux package: `Plinth_0.1.7_amd64.AppImage` (x86_64, runs without installing)
- Checksums are in the release. The installers are not code-signed; SmartScreen warns on first run on Windows.

Install it over 0.1.6 directly: settings, models, engine builds and the model library stay where they are, and no model
has to be imported or converted again because of this version. The Linux packages still need **glibc 2.39 or newer** —
Ubuntu 24.04+ and Debian 13+; Debian 12 and older are not supported by this build. There is still no macOS build.

0.1.7 is five things: the cards the engine can actually use, a library folder you choose and can move, downloads that
outlive a reload, a model switched by a request, and LAN access that needs no key.

### Every graphics card the engine can use (#142)

Plinth used to decide the graphics cards from the outside. A launch got one device — always the card with the most
memory — the memory estimate read that one card, and a PC with two cards was refused by auto-load because Plinth "could
not tell which one the engine would use". The engine was never asked what it can do with more than one card.

- **Automatic means every suitable card.** `Devices: auto` (the default) selects every card that suits the build: every
  card of the build's vendor, in the order the probe lists them. Nothing is chosen by memory size any more.
- **Every figure a launch depends on is the set's total.** The memory estimate, the free video memory the context is
  sized from and the offload decision use the summed figures of the selected cards, so two 16 GB cards are one 32 GB
  place for the engine. If one card of the set does not report free memory, the figure is unknown rather than a partial
  sum — the estimate never counts memory nobody checked. A two-card PC is no longer a reason to refuse a start.
- **The flags come from the engine's own `--help`.** For the Strata GGUF route, Plinth runs the build's `--help` once
  per build file and reads whether it documents `--layer-split`, `--split-device` and `--tensor-split`, and which form
  their values take. A build that documents the split gets `--layer-split auto --split-device 0,1` (or one flag per
  card), or `--layer-split auto --tensor-split <each card's memory>` when the help documents only that, and the plan
  says the model is spread over those cards and why.
- **A build that does not document them is started on one card, with a note — never refused.** The note names the card
  it starts on, the cards that stay idle, and the flags to add to the extra arguments if the build has them. A build
  whose `--help` did not answer at all gets the same single-card start and a note that says the build could not be
  asked. A preview runs nothing: it writes the single-card form and says a real start reads the help.
- **The native `.strata` route still takes one card, and says so.** PolyStrata and the native `strata-q4-lite` route
  get `--device <n>`; the whole set is passed only when that build's own help documents `--device` taking more than one
  number. Otherwise the launch starts on the first card of the set and the plan says plainly that this route takes one
  card today, with the other cards idle. Parameters can name a different card.
- **`--devices auto|cpu|N[,N]`** on `plinth run`, and a **Graphics cards** control in Parameters with the same three
  choices: automatic, a chosen set of cards, or none (CPU; llama.cpp only, the Strata engines run on a card and say
  when a CPU choice is not applied). The memory figures follow the choice.
- **The device numbering is checked, not assumed.** A CUDA build is started with `CUDA_DEVICE_ORDER=PCI_BUS_ID` and
  bound to the probed cards by the build's own device ids (`--device CUDA0,CUDA1`), and only after its
  `--list-devices` showed the same cards in the same order as the probe. A Vulkan build is bound the same way. When
  the build's device list cannot be matched to the probe, a start nobody is watching (auto-load) is refused with
  `vram_unreadable` instead of guessing, and a start from the desktop keeps the existing warning and gets no
  `--device`, so the engine picks the cards itself.
- **The rest of the knobs stay the engine's.** Threads, context, batch, mmap, KV type, Flash Attention, expert cache,
  parallel slots, reserve, device and split flags, draft/MTP: the audit table in `crates/plinth-engines/README.md`
  lists, per engine, which default Plinth passes, which it leaves alone, and the two conservative values that stay on
  the Strata GGUF route (`--prefill 256`, `--spec 2`) with the reason — that route's measured command.

### PolyStrata drafting follows the engine (#135)

Plinth wrote `"drafting": "off"` into every Strata-family run config, so PolyStrata's control server always appended
`--no-draft` and a model's own MTP layer could not be used at all — not even through a profile's extra arguments.

- **Automatic is the default.** Drafting is a choice with three values — automatic, off, MTP — and automatic is what a
  launch that chooses nothing gets. Nothing turns the engine's drafting off any more; only an explicit **off** writes
  the two words that the control server turns into `--no-draft`, and **MTP** keeps the draft vocabulary and the 4-bit
  draft head.
- **Automatic follows the file.** The plan step and the launch note say what automatic does with *this* model, read
  from the GGUF header (`nextn_predict_layers`/`block_count` — the `blk.40` layer that `plinth models mtp-check`
  names): the engine drafts with the model's own MTP when the file carries it, and runs its normal path when it does
  not. No error, nothing forced off.
- **MTP is asked for explicitly, and says when it cannot be had.** On **MTP**, the launch adds
  `--draft-vocab-file <control>/data/draft_vocab.bin` and `--draft-head-q4` when the PolyStrata control folder ships
  the file, and the plan says so when it does not. Nothing is downloaded. The plan warns (never refuses) when
  `plinth models mtp-check` finds the old MTP weights or cannot tell, and says which command upgrades or hashes them.
- **What it is worth, measured.** On one PC (RTX 4080 SUPER 32 GB, Qwen4-35B-A3B, PolyStrata 0.1.66, temperature 0,
  256 tokens, same prompt): off 152.3 tok/s with 19 drafts of 34; MTP 188.8 tok/s with 158 drafts of 226 and +116.8 MiB
  of draft head by the engine's own line. The 490-character answer was byte-identical. Automatic takes the MTP path
  for a file that carries `blk.40`, which is the model used in that measurement.
- Parameters, launch profiles and the command preview show the choice, and `plinth run`/profile save take
  `--drafting`. Other engines warn and ignore the field.

### Engine folders you already have (#124)

Pointing Plinth at a folder that holds an engine could end with nothing on the engines page and nothing said.

- **Found but not usable is listed, with the reason.** The scan now reports what it rejected: the engine, the folder,
  the executable that made it look like an engine, where it came from, and one sentence of reason (an interrupted
  download, another component's package, a Strata folder with the control server but no engine). The engines page
  shows such a folder with a "Found, not yet usable" badge, the folder, the executable and the sentence, and no
  button: nothing is imported and nothing is run from it.
- **The Terminal bundle is found.** An already-installed Strata folder whose control tree sits in the installer's
  `terminal/current` (or the newest `terminal/<release>`) was never looked at; the scan now tries both. Only
  release-shaped folder names are taken — a scratch folder is not mistaken for an engine.
- **An official Basalt folder imports without Python, the converter or the runtime.** The imported build links the
  serve tree at the paths the engine reads it from (`serve/`, `tools/`, `data/`, `src/serve` beside the executable),
  not under `bin/`. One helper decides where that tree goes, so the paths an import links cannot drift from the paths
  a folder is refused for. Reverting the fix makes four import tests fail.

### Settings › Storage: choose, add and move the library (#125)

The library had no home of its own in Settings: it could only be changed from the prepare page, or by moving the whole
profile with `PLINTH_DATA_DIR`.

- **A Storage card.** The folder in use and its free space, "open folder", and every known root with the resolved
  absolute path. A new folder can be added and made active, and the card offers the two meanings of that explicitly:
  **only change the path** (nothing moves, nothing is deleted, the old folder stays a known folder) or **move the
  models**. A nested path such as `D:\AI\models\llm` is created whole and works.
- **The move is checked, not copied blindly.** On one volume the managed folders are renamed (instant, nothing copied).
  On another volume every file is copied, checked against its source by SHA-256, the library's hard links are kept as
  links (one copy, not two), and only then are the source folders taken away. A copy that fails, is stopped or cannot
  fit is taken back whole from a staging folder next to the target; the source is never touched. Free space is checked
  before the first byte and a refusal names the numbers.
- **Safety gates in front of a move.** A move refuses while a download, conversion, engine install or MTP task is
  running (naming the tasks), while any unfinished download (`.part`) is under the downloads folder (naming the
  files), and while an imported model uses files outside the library — those are not part of the root, the plan lists
  the models and their files, and the dialog disables the move. Imports, removals and cleanups count as writers too:
  they wait for a move, and a move waits for none of them. "Only change the path" is not gated, because it moves
  nothing.
- **Nothing is deleted for you.** A folder stays in the known list after the library moves away from it and Plinth
  never deletes it. A chosen folder is refused when it is inside (or around) the library it replaces, when it cannot
  be resolved, or when it cannot be written to.
- **`PLINTH_DATA_DIR` is a different thing, and the card says so.** It moves the settings folder and takes every
  library root with it; this page changes only where the models are.
- **The library opens before its folders are walked (#137).** The folder scan used to hold the first screen behind it.
  The app now starts reading the library without waiting, shows an explicit "indexing the library" state instead of an
  empty list that reads as "no models", and keeps the folder listing in `<library>/derived/.library-index.json`,
  keyed on each folder's mtime and size. An import or a removal forgets its folder, so new and removed models appear at
  once; the walk skips dot-directories and cuts a folder that lists an unreasonable number of files directly, naming
  the cut folders in the app log.

### Downloads that survive a reload (#130)

A download lives in the backend, but the page's run state lived only in the window. A reload left the backend
downloading at full speed while every progress event was dropped, and the only place the run showed was the prepare
page's preview card — unreachable from anywhere else.

- **A running download comes back.** The app keeps a small snapshot per prepare/download run (the plan, the mode, the
  files, the start time, the last event of each step), and a `task_active` command answers which runs are still going,
  newest first, with task id, step, bytes done and total, percent, rate, current file, and whether it can be paused,
  resumed or cancelled. The page asks on start and binds to the run again; a progress event for a task the page does
  not know asks once and binds instead of returning. How a download runs did not change.
- **A top-bar entry while it runs.** A permanent "Downloading NN%" pill sits next to the update badge on every page,
  visible while a run is going and gone when it ends; it opens the prepare page with the details and the pause, resume
  and cancel buttons.
- **Leftover partials are shown, read-only.** Unfinished `.part.json` runs of a process that is gone are listed on the
  prepare page as a read-only notice: the downloader resumes from such a file when the same file is downloaded again,
  but no task in this process can take it over.

### ModelScope as a real download source (#80, second stage)

0.1.6 shipped the copy-download-links action only. This version makes ModelScope (modelscope.cn) an alternative source
for model files, behind a setting. Hugging Face stays the default and the authority a plan is made from; ModelScope is
tried only in the order you choose.

- **Source order (Settings → Network).** Four choices: *Hugging Face only* (the default, exactly the behaviour of
  earlier versions), *Hugging Face, then ModelScope*, *ModelScope, then Hugging Face*, and *ModelScope only*. The order
  is stated in the settings and on the prepare page — nothing switches source silently when the setting says Hugging
  Face only. While a download runs, the prepare page names the source that is serving the bytes.
- **What ModelScope serves.** ModelScope carries most GGUF repositories under the same `owner/name` and the same bytes.
  Its download address is `modelscope.cn/models/{repo}/resolve/{revision}/{file}`; its file listing
  (`/api/v1/models/{repo}/repo/files`) gives each file's size and SHA-256, and its default branch is called `master`
  there. A repository ModelScope does not carry fails over to the next source in your order, keeping every byte
  already downloaded.
- **Checks are unchanged.** Every file is still verified against the fingerprint the plan declared (from Hugging
  Face): size and SHA-256. A file whose bytes fail that check is never stored, from either source. Before
  quarantining it, the download retries once from the next source (the bad bytes are deleted, never mixed with the
  retry's), and a final mismatch is reported with the source named.
- **Copy links follow the choice.** The prepare page's *Copy download links* puts the chosen source's addresses on the
  clipboard, one per line; with ModelScope first, the Hugging Face addresses are offered beside them as the fallback.
  A native pack plan offers only Hugging Face links: native packs and engine builds remain Hugging Face (and GitHub)
  downloads.
- **Token.** Public ModelScope files need no token. An optional ModelScope token can be saved in Settings; like the
  Hugging Face token it is kept in the operating system's credential store, shown only as saved/not saved, and sent
  only to ModelScope origins — never to Hugging Face, a mirror, or a CDN redirect target. The two tokens are kept
  apart.
- **CLI.** `plinth download` gained `--modelscope-endpoint`, shares the settings' source order, and its
  `--dry-run`/JSON output names the source that answered.

### Chat: pictures and text files (#131)

The workbench chat could only send text.

- **Attach, drop or paste.** The composer has an attach button, accepts a drop on the card and a pasted picture, and
  shows one chip per file with a remove button — the picture's own thumbnail, or the file's name and size.
- **What it accepts.** Pictures: PNG, JPEG, WebP, GIF and BMP, up to 10 MB each. Text: text, code and Markdown files
  up to 4 MB each, with at most 256 KB of a longer file sent and a truncation note in its place. At most 8 files on one
  message. A PDF or an Office document is not sent, and the chip says why.
- **A picture needs a model that can see.** Attaching a picture to a text-only model is refused before anything is
  read, through the same multimodal facts the library card and the prepare plan use; the quiet line above the field
  names the model and the way out. A page that gets past the composer is refused again on send.
- **The request is built, not improvised.** The message's attachments become OpenAI content parts (text, and
  `image_url` data URLs) or Anthropic blocks (text, and a base64 image source), built by the same code the engines
  crate tests. The message keeps the one copy of the bytes — the composer lets go once the message is sent — and the
  window no longer swallows HTML5 drops.
- **Local only.** The bytes go to the engine running on this PC through the local gateway. Plinth uploads nothing to
  Hugging Face, ModelScope or anywhere else.

### One model at a time, switched on request (#240)

A chat client can only call `/v1`, and Plinth runs one model at a time, so choosing another model in the client used to
fail with 409 or wait: auto-load never stopped the running model.

- **A request that names another model switches to it.** If the named model's own auto-load is allowed, a different
  model is running, and no other request is in flight, the running model is stopped, the named one loaded, and the
  request is answered by it. The estimate and the plan come before the stop, so a request that cannot start leaves the
  running model alone.
- **One switch at a time.** The switch is one operation under the host's operation lock, with the manager's flight as
  the single switch lock: no parallel loads, and `/plinth/v1` load and stop keep their meaning. Nothing becomes
  multi-model resident.
- **A request in flight is never killed.** It gets `409 switch_busy` with `Retry-After: 5`, immediately. For the length
  of a switch, a request that names any other model gets `409 another_model_loading` (naming the model being loaded)
  with `Retry-After: 5` instead of being handed to the model that is about to stop. A switch that fails after the stop
  leaves nothing running and nothing locked, and the attempt is recorded as failed (`500 load_failed`).
- **A setting, on by default.** Settings → auto-load gains *Switch models when a request asks for another one*. It
  only applies to models whose own auto-load is on, so it is never on where auto-load is off. `plinth autoload set
  --switch-models` and `plinth serve --switch-models` expose it to scripts, and the client-facing rules are in
  `crates/plinth-engines/README.md` and `docs/cli-for-agents.md`.

### The two remote keys, named (#121)

The settings copy said a device with the admin key could do more than chat, which reads as "the admin key can chat";
a management key pasted into a chat client got a bare 401.

- **Each key says which interface it opens.** The remote-management block warns that the admin key is not a chat key,
  that chat clients (Open WebUI, Cherry Studio, ...) take the access key, and that remote model switching goes through
  auto-load, one model at a time.
- **The 401 names the mistake.** A management key on a chat route says it is the management key and that chat clients
  use the access key; an access key on a management route says the management API needs the management key. The
  routes, the allow/deny decisions, the failure counter and the rate limiter are unchanged, the code stays
  `key_required`, and the presented key never appears in the message.

### LAN access without a key, and the gateway's own admin page (#134)

0.1.6 required a key for every device on the network. 0.1.7 makes "reachable from my own network" one switch whose
default is deliberately convenient.

- **One switch, off by default.** *Let other devices use it* turns LAN access on without a key: a private address of
  the local network gets `/v1` and `/plinth/v1` with no key at all. A key is generated silently, so switching to key
  mode later needs no extra step. **Require a key** is one more switch in the same settings file and brings the 0.1.6
  rules back for a LAN (the access key for chat clients, the management key for `/plinth/v1`); turning it off asks for
  confirmation first. A settings file from an earlier version with remote access on but no LAN block is read as "LAN
  on, keys required", exactly as it behaved before.
- **Only private sources are admitted.** 10/8, 172.16/12, 192.168/16, IPv6 ULA `fc00::/7` and link-local `fe80::/10`.
  A public source is `403 public_address` **before any key is looked at**, even when the socket is bound to `0.0.0.0`,
  so a PC behind a port forward does not serve the internet by accident. Loopback is always admitted. Tailscale and
  other CGNAT addresses (`100.64/10`) are not in the accepted set and are refused — and, because they are, they are
  no longer offered as usable URLs.
- **Host and Origin are checked either way.** Every state-changing request from another device must carry this PC's
  address or name as `Host`, and a browser `Origin` must be that same origin, this PC's own name or address, or the
  app's own origin. No-key mode relaxes neither check, and a reverse proxy in front must preserve the original `Host`.
- **The `/admin` page.** The gateway serves its own management page at `/admin`: status (running model, port, uptime,
  connected clients, the last request lines), the model list with load/switch/stop, the LAN switches and addresses, and
  the library, engines and proxy read-only. Plain HTML, CSS and ES modules — no build step, no third-party code,
  Chinese and English, one column below 720px. It carries no key, no file browser and no shell. With the LAN mode off,
  this PC can read the page but its switches are disabled, because changing anything from a program on this PC still
  needs the local management token; a program that attaches no admin hook (the CLI) answers `501` and the page says
  the switches are changed in the app.
- **Settings shows what it means.** The LAN addresses with copy buttons, the admin page address, and the devices that
  connected (IP, requests, how long ago, last path), plus a warning in plain words: with no key, anyone on the network
  can call the API, load, switch and stop models, and change the LAN switches on `/admin`.
- **CLI.** `plinth gateway --listen 0.0.0.0` (and `plinth run` with a LAN address) starts in the same no-key LAN mode
  as the app instead of refusing. A key is required again with `--require-key`, an explicit `--access-key`,
  `--generate-key`, `--management-remote`, or a settings file that already says keys are required — so nothing that
  used to need a key silently stops needing one.

### Updating a Linux install from the app (#133)

The Windows card cannot promise anything true on Linux, where the packages carry no signature and no installer runs.

- **The release manifest carries the Linux packages.** `latest.json` keeps its signed `windows-x86_64` entry and gains
  `linux-x86_64` with one entry per package (AppImage, deb): version, the GitHub release asset, the SHA-256 and the
  byte size. The Linux packages are not signed, so the checksum is the whole integrity check: the address must be an
  HTTPS release asset of this repository, the version must be newer by semver, and size and SHA-256 are verified
  before anything is written.
- **An AppImage replaces itself, atomically.** The verified file is made executable, the running one is kept as
  `<name>.old` (a hard link, a copy as fallback), the new file is renamed over it, and the `.old` fallback is dropped
  at the next successful start. A refusal, a partial download or a file in another folder leaves the running file
  exactly as it was. An AppImage in a folder you cannot write to simply fails the rename and says so.
- **A deb is downloaded, not installed.** The `.deb` goes to your downloads folder with its SHA-256 shown, and the card
  offers `sudo apt install ./Plinth_<version>_amd64.deb` with a copy button and "open downloads folder". **Plinth never
  calls `sudo` or `pkexec`**, and quitting Plinth is not required.
- **The card is honest about the trust model.** It says the packages are unsigned and shows the SHA-256 from
  `latest.json`, read over HTTPS from the GitHub release page; a download from another host or over plain HTTP is
  refused. The check runs at start through the same daily loop as Windows (auto downloads and offers the restart,
  remind only notifies), and a failed check keeps the old install and says which check failed.
- **Publishing.** `make-latest-json.mjs` takes `--linux-appimage` and `--linux-deb`, checks that each file name carries
  the manifest version and that the URL is that tag's release asset over HTTPS, and records the real SHA-256 and size;
  without the flags the manifest is the Windows-only one it was. `docs/linux-updates.md` explains both flows, the trust
  model and what a release must publish.

### Between 0.1.6 and 0.1.7: the China network audit (#141)

`docs/network-audit-china-no-vpn.md` is a read-only audit, not a feature. It follows a person in mainland China who has
no VPN and no system proxy through the four journeys that need the network (discover, download, install and update the
engines, update Plinth itself), and lists where a check that depends on GitHub's own API fails precisely when GitHub is
unreachable. Nothing in the product changed because of it; it is the written base for 0.1.8 planning, including the
statements that cannot be settled without running against a blocked network.

### What is not in this version

- **Multi-GPU was not run on real dual-GPU hardware.** The flags, the summed figures and the single-card fallbacks are
  covered by unit tests and by previews; the path that ran on a real card is the one-card path. A dual-GPU start is
  the first thing to verify after this release, and the plan note tells you which path the build took.
- **The native `.strata` route (PolyStrata, `strata-q4-lite`) still uses one card.** It gets a whole set only when its
  own help documents `--device` with several numbers; until then the plan says one card and the others stay idle.
- **No-key LAN access is a deliberate convenience mode, not a security feature.** Anyone who can reach the address can
  call the API and the admin page. Use it on a network you trust; *Require a key* restores the 0.1.6 rules.
- **ModelScope is new and Hugging Face remains the default.** Not every Hugging Face repository exists on ModelScope
  under the same id, a ModelScope copy can lag or differ, and that is what the fallback and the fingerprint check are
  for: a different file is refused, never quietly accepted. Only model files (GGUF first) can come from ModelScope;
  native packs and engine builds stay on Hugging Face and GitHub, and Hub search still reads Hugging Face.
- **Thunder/迅雷 is not integrated.** There is no integration with Thunder or any external download manager, and no
  link is handed to one. That needs a compliance review first (what a third-party download manager may do with the
  URLs, accounts and traffic it is given), which has not happened; the copy-links action remains the manual path.
- **The Linux packages are unsigned.** The SHA-256 in `latest.json` and the HTTPS release-asset address are the whole
  check, so a compromised release page is the remaining risk; code signing would be a separate piece of work.
- **There is no macOS build.**

---

## 中文

### 下载与校验

- 仓库：`https://github.com/Scorp1o117/plinth`
- 发布页：`https://github.com/Scorp1o117/plinth/releases/tag/v0.1.7`
- Windows 安装包：`Plinth_0.1.7_x64-setup.exe`（Windows x64，按当前用户安装，不需要管理员权限）
- Linux 包：`Plinth_0.1.7_amd64.deb`（Ubuntu 24.04 及更新版本与其衍生版，x86_64；Debian 13+）
- Linux 包：`Plinth_0.1.7_amd64.AppImage`（x86_64，免安装直接运行）
- 校验和在发布页里。安装包没有代码签名，Windows 首次运行会弹出 SmartScreen 警告。

可以直接覆盖 0.1.6 安装：设置、模型、引擎构建和模型库都留在原处，这个版本不会让任何模型重新导入或重新转换。Linux 包仍然需要
**glibc 2.39 或更新**——Ubuntu 24.04+ 和 Debian 13+；Debian 12 及更早的版本跑不了这个构建。仍然没有 macOS 版本。

0.1.7 是五件事：引擎真正能用的显卡、你自己选并且能搬动的模型库、重新加载页面也不会丢的下载、由请求来切换模型，以及不用密钥的局域网访问。

### 引擎能用上的每一张显卡（#142）

以前显卡是 Plinth 从外面定的：一次启动只给一个设备，永远给显存最大的那张卡；内存估算也只读那一张；一台两张卡的电脑会被自动加载
拒绝，理由是 Plinth「说不清引擎会用哪一张」。Plinth 从来没有问过引擎自己拿多张卡能做什么。

- **自动就是所有合适的卡。** `Devices: auto`（默认）选中所有适合这个构建的卡，也就是该构建厂商的每一张卡，按探测顺序排列。
  不再按显存大小挑了。
- **启动依赖的每个数字都是这组卡的总和。** 内存估算、用来定上下文的空闲显存、以及卸载（offload）的判断，都用所选卡的总和，所以
  两张 16 GB 的卡对引擎来说就是一个 32 GB 的位置。如果组里有一张卡报不出空闲显存，这个数字就是未知，而不是一个部分和——估算不会
  去算没人核实过的内存。两张卡的电脑不再是拒绝启动的理由。
- **参数来自引擎自己的 `--help`。** Strata 的 GGUF 路线，每个构建文件跑一次 `--help`，看它是否写了 `--layer-split`、
  `--split-device`、`--tensor-split`，以及它们的值是什么形式。写了分层参数的构建会拿到
  `--layer-split auto --split-device 0,1`（或每张卡一个参数），只写了 `--tensor-split` 的拿到
  `--layer-split auto --tensor-split <每张卡的显存>`，计划里会说明模型铺在哪几张卡上、为什么。
- **没写这些参数的构建只在第一张卡上启动，并给一句说明——绝不拒绝。** 说明会写清楚它在哪张卡上启动、哪些卡闲着，如果这个构建支持，
  还给出该往额外参数里加什么。`--help` 完全没有回应的构建也是同样的单卡启动，说明里写清楚问不到它。预览不运行任何程序：它写单卡形式，
  并说明真正的启动会去读 help。
- **原生 `.strata` 路线仍然只用一张卡，并且明说。** PolyStrata 和原生 `strata-q4-lite` 拿到 `--device <n>`；只有当那个构建
  自己的 help 写了 `--device` 能接多个编号时，才传整组。否则就按组里第一张卡启动，计划里直说这条路线目前只吃一张卡、其余卡空着。
  参数页可以另外指定一张卡。
- **`--devices auto|cpu|N[,N]`**：`plinth run` 上就有，参数页对应一个**显卡**控件，同样是三个选择：自动、自选的一组卡、或不用卡
  （CPU；只有 llama.cpp 支持，Strata 系引擎只在卡上跑，选了 CPU 会说没有生效）。内存数字跟着选择走。
- **设备编号是核对过的，不是猜的。** CUDA 构建用 `CUDA_DEVICE_ORDER=PCI_BUS_ID` 启动，先看它自己的 `--list-devices` 是否
  和探测结果同样的卡、同样的顺序，再用它自己的设备编号（`--device CUDA0,CUDA1`）绑定；Vulkan 构建同理。对不上时，没人看着的启动
  （自动加载）会用 `vram_unreadable` 拒绝，而不是自己猜；从桌面发起的启动保留原来的警告，并且不传 `--device`，让引擎自己挑卡。
- **其余参数仍然是引擎自己的。** 线程、上下文、批大小、mmap、KV 类型、Flash Attention、专家缓存、并行槽、预留、device/分层参数、
  draft/MTP：`crates/plinth-engines/README.md` 里的审查表按引擎列出 Plinth 传了哪个默认值、哪些不动，以及 Strata GGUF 路线上
  保留的那两个保守值（`--prefill 256`、`--spec 2`）和保留的理由——那是那条路线量过的命令。

### PolyStrata 的投机解码跟随引擎（#135）

Plinth 以前往每个 Strata 系运行配置里写 `"drafting": "off"`，所以 PolyStrata 的控制服务器总是追加 `--no-draft`，模型自带的 MTP
层根本用不上——连通过配置文件的额外参数都不行。

- **默认是自动。** 投机解码是一个三选一的值——自动、关、MTP——什么都没选的启动拿到的就是自动。不再有任何东西替引擎关掉投机解码；
  只有明确选**关**才会写出控制服务器识别的那两个词（变成 `--no-draft`），选 **MTP** 则保留 draft 词表和 4-bit draft head。
- **自动看文件本身。** 计划步骤和启动说明会写清楚自动对*这个*模型做了什么，依据是 GGUF 头里的
  `nextn_predict_layers`/`block_count`（也就是 `plinth models mtp-check` 提到的 `blk.40` 层）：文件带 MTP 层，引擎就用它自己
  的 MTP；没有就走正常路径。不报错，也不强行关掉。
- **MTP 是明确要求的，拿不到也会说。** 选 **MTP** 时，如果 PolyStrata 控制目录里有那个文件，启动会加
  `--draft-vocab-file <control>/data/draft_vocab.bin` 和 `--draft-head-q4`；没有时计划里会说。不会下载任何东西。`plinth models
  mtp-check` 发现旧 MTP 权重或判断不了时，计划只警告（不拒绝），并给出升级或算哈希的命令。
- **效果是量过的。** 在一台机器上（RTX 4080 SUPER 32 GB，Qwen4-35B-A3B，PolyStrata 0.1.66，温度 0，256 token，同一个 prompt）：
  关 152.3 tok/s（34 次里 19 次命中 draft）；MTP 188.8 tok/s（226 次里 158 次命中）并按引擎自己的输出多 116.8 MiB draft head。
  那段 490 字符的回答逐字节相同。自动对带 `blk.40` 的文件就走 MTP，也就是那次测量用的模型。
- 参数页、启动配置和命令预览都显示这个选择，`plinth run` 和保存配置接受 `--drafting`。其他引擎会警告并忽略这个字段。

### 你已有的引擎文件夹（#124）

把 Plinth 指向一个确实放着引擎的文件夹，结果引擎页上什么都没有、也没人解释——这个版本把这种情况说出来。

- **找到但还不可用，会列出来并写明原因。** 扫描现在会报告它拒绝的东西：是哪个引擎、哪个文件夹、让它看起来像引擎的那个可执行文件、
  来源，以及一句原因（下载被打断、别的组件的包、有控制服务器却没有引擎的 Strata 文件夹）。引擎页用「已找到，暂不可用」标记这样的
  文件夹，写出文件夹、可执行文件和那句原因，并且没有按钮：不导入任何东西，也不会从它启动任何东西。
- **安装器的 Terminal 目录也能找到了。** 已经装好的 Strata，如果控制树在安装器的 `terminal/current`（或最新的
  `terminal/<release>`）里，以前根本不会被看到；扫描现在两个都会试。只认像发布版本号的目录名，草稿目录不会被当成引擎。
- **官方 Basalt 文件夹不装 Python、转换器或运行时也能导入。** 导入的构建会把 serve 树链接到引擎真正读取的位置（可执行文件旁的
  `serve/`、`tools/`、`data/`、`src/serve`），而不是 `bin/` 下面。现在由一个函数决定这棵树放在哪里，所以「导入时链接的路径」和
  「拒绝一个文件夹时检查的路径」不会再各走一条。把这个修复回退，会有四个导入测试失败。

### 设置 › 存储：选择、添加和搬动模型库（#125）

模型库在设置里一直没有自己的位置：只能从准备页改，或者用 `PLINTH_DATA_DIR` 把整个配置目录搬走。

- **存储卡片。** 当前使用的文件夹和它的剩余空间、「打开文件夹」，以及所有已知的根目录和它们解析后的绝对路径。可以添加一个新文件夹并
  设为当前，卡片把这个动作的两种含义明确摆出来：**只改路径**（不搬文件、不删东西，旧文件夹仍留在已知列表里）或**搬动模型**。
  像 `D:\AI\models\llm` 这样的嵌套路径会被整条创建，并且能用。
- **搬动是核对过的，不是盲目复制。** 同一个卷上，受管文件夹直接改名（瞬时，不复制）；换一个卷，每个文件都复制、按 SHA-256 和源
  核对、库里的硬链接仍保持为链接（一份而不是两份），最后才把源文件夹拿掉。复制失败、被停止或空间不够时，会从目标旁边的暂存文件夹
  整个回滚，源文件一个字节都不动。第一个字节之前就检查剩余空间，拒绝时会把数字写出来。
- **搬动前面的安全闸门。** 有下载、转换、引擎安装或 MTP 任务在跑时，搬动会被拒绝（会点名是哪些任务）；下载目录里存在任何没下完的
  （`.part`）文件时会被拒绝（会点名文件）；导入的模型用到库外文件时也会被拒绝——那些文件不属于根目录，计划会列出模型和它们用到的
  文件，对话框会把搬动按钮关掉。导入、删除和清理也算写入方：它们会等搬动结束，而搬动不等它们。「只改路径」不受限制，因为它不搬东西。
- **不会替你删东西。** 模型库搬走之后，旧文件夹仍留在已知列表里，Plinth 永远不删它。选的文件夹如果在新库里面（或包着新库）、如果
  解析不了、如果写不进去，都会被拒绝。
- **`PLINTH_DATA_DIR` 是另一回事，卡片会说清楚。** 它搬的是设置目录，并带走所有模型库根目录；这个页面只改模型放在哪里。
- **模型库先打开，再慢慢扫文件夹（#137）。** 以前文件夹扫描会把第一屏卡在后面。现在应用不等它就开始读库，列表在扫描期间显示明确的
  「正在索引模型库」状态，而不是一个看起来像「没有模型」的空列表；文件夹清单存在 `<library>/derived/.library-index.json`，
  按每个文件夹的 mtime 和大小做键。导入或删除会让对应文件夹的缓存失效，所以新模型和已删除的模型立刻就能看到；扫描会跳过点开头的
  目录，直接列了太多文件的文件夹会被截断（保留模型文件优先），被截断的文件夹会写进应用日志。

### 重新加载也不会丢的下载（#130）

下载在后端跑，但页面的运行状态只活在窗口里。重新加载之后，后端还在全速下载，进度事件却全被丢掉；这个运行唯一显示的地方是准备页的
预览卡片，而它在别的页面上、重新加载之后就再也到不了。

- **正在跑的下载会回来。** 应用为每个准备/下载运行保留一份很小的快照（计划、模式、文件、开始时间、每一步最后一个事件），
  `task_active` 命令回答哪些运行还在跑，最新的在前，带任务 id、步骤、已完成与总字节、百分比、速度、当前文件，以及能不能暂停、
  继续、取消。页面启动时问一次并重新绑定到这个运行；遇到一个页面不认识的任务的进度事件，会先问一次再绑定，而不是直接返回。
  下载本身怎么跑没有变。
- **运行期间顶栏有一个入口。** 顶栏更新徽标旁边有一个常驻的「正在下载 NN%」小条，运行期间在每一页都看得见，结束后消失；点它打开
  准备页，带详情和暂停、继续、取消按钮。
- **残留的半截文件只读显示。** 进程已经不在的、没下完的 `.part.json` 运行，会在准备页上作为只读提示列出：再下载同一个文件时下载器
  会从这种文件续传，但这个进程里没有任何任务能接管它。

### ModelScope 成为真正的下载来源（#80 第二阶段）

0.1.6 只做了复制下载链接。这个版本把 ModelScope（modelscope.cn）做成模型文件的可选来源，放在设置里。Hugging Face 仍是默认，也是
计划的依据；ModelScope 只在你选的顺序里尝试。

- **来源顺序（设置 → 网络）。** 四个选择：*只用 Hugging Face*（默认，和以前完全一样）、*Hugging Face 然后 ModelScope*、
  *ModelScope 然后 Hugging Face*、*只用 ModelScope*。顺序写在设置里，也写在准备页上——设置说只用 Hugging Face 时，不会悄悄换源。
  下载进行时，准备页会写明正在提供字节的来源。
- **ModelScope 提供什么。** ModelScope 上大多数 GGUF 仓库和 Hugging Face 同名同内容。它的下载地址是
  `modelscope.cn/models/{仓库}/resolve/{版本}/{文件}`；它的文件列表给出每个文件的大小和 SHA-256，默认分支那里叫 `master`。
  ModelScope 没有的仓库会按你的顺序退到下一个来源，已下载的字节保留。
- **校验不变。** 每个文件仍按计划声明的指纹（来自 Hugging Face）校验大小和 SHA-256。校验不过的文件两边都不会入库。隔离之前，下载
  会从下一个来源重试一次（坏字节删掉，不与重试混用）；最后仍不一致时，错误会写明来源。
- **复制链接跟随选择。** 准备页的「复制下载链接」放的是所选来源的地址，每行一个；选了 ModelScope 优先时，旁边还提供 Hugging Face
  的退回链接。原生包计划只给 Hugging Face 链接：原生包和引擎仍从 Hugging Face（和 GitHub）下载。
- **令牌。** 公开的 ModelScope 文件不需要令牌。设置里可以存一个可选的 ModelScope 令牌；和 Hugging Face 令牌一样，它存在操作系统的
  凭据库里，界面只显示已保存/未保存，只发给 ModelScope，不发给 Hugging Face、镜像或 CDN 跳转目标。两个令牌分开存放。
- **命令行。** `plinth download` 新增 `--modelscope-endpoint`，和设置共用来源顺序，`--dry-run` 与 JSON 输出会写明回答的来源。

### 聊天：图片和文本文件（#131）

工作台的聊天以前只能发文字。

- **附加、拖入或粘贴。** 输入框有附加按钮，卡片上可以拖入，也可以粘贴图片；每个文件一个 chip，带移除按钮——图片显示自己的缩略图，
  文本文件显示文件名和大小。
- **接受什么。** 图片：PNG、JPEG、WebP、GIF、BMP，每个最多 10 MB。文本：文本、代码和 Markdown 文件，每个最多 4 MB，更长的文件
  最多发送 256 KB，并在原位置写明截断。一条消息最多 8 个文件。PDF 和 Office 文档不会发送，chip 会说明原因。
- **图片需要能看图的模型。** 给只读文字的模型附加图片，会在读任何字节之前就被拒绝，依据和模型卡片、准备计划用的是同一份多模态事实；
  输入框上方那行安静的字会写出是哪个模型、怎么解决。绕过输入框的页面在发送时还会再被拒绝一次。
- **请求是按形状拼出来的，不是随手拼的。** 消息的附件会变成 OpenAI 的 content parts（文本和 `image_url` data URL）或 Anthropic 的
  blocks（文本和 base64 图片源），用的就是引擎 crate 测试的那份代码。消息只保留一份字节（发出后输入框就放手了），窗口也不再吞掉
  HTML5 的拖放事件。
- **只在本机。** 这些字节通过本地网关发给这台电脑上运行的引擎。Plinth 不会把它们上传到 Hugging Face、ModelScope 或任何别的地方。

### 一次一个模型，由请求来切换（#240）

聊天客户端只能调 `/v1`，而 Plinth 一次只跑一个模型，所以在客户端里换一个模型以前只会得到 409 或者干等：自动加载从不会停掉正在跑的
模型。

- **请求点名另一个模型，就切过去。** 如果被点名的模型自己的自动加载是允许的、当前跑的是另一个模型、并且没有别的请求在飞，就会停掉
  正在跑的模型、加载被点名的那个，并由它来回答。估算和计划在停之前就做完，所以起不来的请求会留着正在跑的模型不动。
- **一次只切一个。** 切换是宿主操作锁下的一个操作，管理器里的 flight 就是那把唯一的切换锁：没有并行加载，`/plinth/v1` 的 load 和
  stop 语义不变。不会有多个模型同时常驻。
- **在飞的请求永远不会被杀掉。** 它立刻拿到 `409 switch_busy` 和 `Retry-After: 5`。切换期间，点名任何别的模型的请求会拿到
  `409 another_model_loading`（写明正在加载哪个模型）和 `Retry-After: 5`，而不是被交给那个马上要停掉的模型。停掉之后才失败的切换
  不会留下任何在跑的东西、不会留下锁，并记为一次失败（`500 load_failed`）。
- **一个默认打开的设置。** 设置 → 自动加载新增「当请求点名另一个模型时切换模型」。它只对被允许自动加载的模型生效，所以自动加载关着
  的地方它永远不会打开。`plinth autoload set --switch-models` 和 `plinth serve --switch-models` 让脚本也能设，面向客户端的规则
  写在 `crates/plinth-engines/README.md` 和 `docs/cli-for-agents.md` 里。

### 两个远程密钥，说清楚各开哪扇门（#121）

设置的文案说「有管理密钥的设备能做更多事」，读起来像「管理密钥也能聊天」；把管理密钥贴进聊天客户端的人只得到一个光秃秃的 401。

- **每个密钥说清楚它开哪个界面。** 远程管理区块现在会提醒：管理密钥不是聊天密钥，聊天客户端（Open WebUI、Cherry Studio 等）用
  访问密钥，远程换模型走自动加载，一次一个。
- **401 会说出错在哪。** 在聊天路由上用管理密钥，会说明这是管理密钥、聊天客户端要用访问密钥；在管理路由上用访问密钥，会说明管理
  API 要的是管理密钥。路由、允许/拒绝判断、失败计数和限速都没变，错误码仍是 `key_required`，而且消息里永远不会出现你提交的那个密钥。

### 不用密钥的局域网访问，和网关自己的管理页（#134）

0.1.6 要求网络上每台设备都带密钥。0.1.7 把「让我的网络够得着」变成一个开关，它的默认值是刻意选的方便模式。

- **一个开关，默认关。** 「让其他设备使用它」打开局域网访问，而且不要密钥：本地网络的私有地址可以完全不带密钥地用 `/v1` 和
  `/plinth/v1`。密钥会在后台静默生成，所以以后切到密钥模式不需要额外步骤。**要求密钥** 是同一个设置文件里的另一个开关，打开后
  局域网回到 0.1.6 的规则（聊天客户端用访问密钥，`/plinth/v1` 用管理密钥）；关掉它之前会先要确认。旧版本的设置文件如果是远程访问
  开着、但没有 LAN 区块，会按「LAN 开、需要密钥」读取，和它以前的行为一模一样。
- **只接受私有来源。** 10/8、172.16/12、192.168/16、IPv6 ULA `fc00::/7` 和链路本地 `fe80::/10`。公网来源在**查任何密钥之前**
  就是 `403 public_address`，即使 socket 绑定在 `0.0.0.0` 上——所以一台被端口转发的电脑不会顺手把服务开到互联网上。回环地址永远
  放行。Tailscale 和其他 CGNAT 地址（`100.64/10`）不在接受集合里，会被拒绝；因为会被拒绝，它们也不再被当成可用的地址列出来。
- **两种模式下都检查 Host 和 Origin。** 来自其他设备的每个会改变状态的请求，`Host` 必须是这台电脑的地址或名字；浏览器的 `Origin`
  必须与它同源、是这台电脑自己的名字或地址，或者是应用自己的 origin。无密钥模式不会放松任何一项检查，前面放反向代理时必须保留原始
  `Host`。
- **`/admin` 页面。** 网关自己提供管理页 `/admin`：状态（正在跑的模型、端口、运行时长、连进来的客户端、最近几行请求）、带加载/切换/
  停止的模型列表、LAN 开关和地址，以及只读的模型库、引擎和代理。纯 HTML、CSS 和 ES 模块——没有构建步骤，没有第三方代码，中英双语，
  720px 以下单列。它不携带密钥，没有文件浏览器，也没有 shell。LAN 模式关着时，这台电脑能读这个页面，但开关是禁用的，因为从这台
  电脑上的程序改任何东西仍然需要本地管理令牌；没有挂上管理钩子的程序（命令行）会回 `501`，页面会说明开关要在应用里改。
- **设置里写的就是你实际得到的东西。** LAN 地址带复制按钮，管理页地址，以及连进来的设备（IP、请求数、多久以前、最后一个路径），
  再用大白话警告一次：没有密钥时，网络上任何人都能调 API、加载/切换/停止模型，也能在 `/admin` 上改 LAN 开关。
- **命令行。** `plinth gateway --listen 0.0.0.0`（以及用 LAN 地址的 `plinth run`）现在和应用一样以无密钥 LAN 模式启动，而不是
  直接拒绝。需要密钥时用 `--require-key`、明确的 `--access-key`、`--generate-key`、`--management-remote`，或者一份本来就写着
  需要密钥的设置文件——所以以前需要密钥的东西不会悄悄变成不需要。

### 在应用里更新 Linux 安装（#133）

Windows 那张更新卡片在 Linux 上说不出任何真话：那里的包没有签名，也没有安装器在跑。

- **发布清单带上 Linux 包。** `latest.json` 保留签名的 `windows-x86_64` 条目，并新增 `linux-x86_64`，每个包一条（AppImage、deb）：
  版本、GitHub 发布资产、SHA-256 和字节大小。Linux 包没有签名，所以校验和就是全部的完整性检查：地址必须是这个仓库的 HTTPS
  发布资产，版本必须按 semver 更新，大小和 SHA-256 在写任何东西之前核对。
- **AppImage 原子地替换自己。** 核对过的文件加上可执行权限，正在运行的那个保留为 `<name>.old`（硬链接，不行就复制），新文件改名
  覆盖它，`.old` 在下次成功启动时删掉。拒绝、下载不完整或文件在别的文件夹里时，正在运行的文件一个字节都不变。放在没有写权限的文件夹
  里的 AppImage 就是改名失败，并且会说出来。
- **deb 只下载，不安装。** `.deb` 下到你的下载文件夹并显示 SHA-256，卡片给出 `sudo apt install ./Plinth_<版本>_amd64.deb`，带
  复制按钮和「打开下载文件夹」。**Plinth 从不调用 `sudo` 或 `pkexec`**，也不需要先退出 Plinth。
- **卡片对信任模型是诚实的。** 它说清楚包没有签名，并显示从 `latest.json`（经 HTTPS 从 GitHub 发布页读来）得到的 SHA-256；从别的
  主机或走明文 HTTP 下载一律拒绝。检查和应用一样走每天一次的循环（自动模式直接下载并提示重启，提醒模式只发通知），检查失败会保留
  旧安装，并说明是哪一项检查失败。
- **发布。** `make-latest-json.mjs` 支持 `--linux-appimage` 和 `--linux-deb`：核对每个文件名带清单里的版本、URL 是该 tag 的
  HTTPS 发布资产，并记录真实的 SHA-256 和大小；不带这些参数时，清单还是原来的 Windows 专用那份。`docs/linux-updates.md` 讲清
  两条流程、信任模型，以及一次发布必须交出什么。

### 0.1.6 到 0.1.7 之间：中国网络审查（#141）

`docs/network-audit-china-no-vpn.md` 是一份只读审查，不是一个功能。它跟着一位没有 VPN、也没有系统代理的中国大陆用户，走完四个需要
联网的过程（发现模型、下载、安装和更新四个引擎、更新 Plinth 自己），并列出哪些依赖 GitHub 自己 API 的检查恰好会在 GitHub 不可达时
失败。产品没有因为它改动任何东西；它是 0.1.8 规划的书面基础，也包括那些不真的在受限网络里跑一次就无法下结论的条目。

### 这个版本没有的

- **多卡没有在真的双卡机器上跑过。** 参数、合计数字和退回单卡的路径由单元测试和预览覆盖；在真卡上跑过的是单卡路径。双卡启动是发布
  之后第一件要验证的事，计划说明会告诉你这个构建走了哪条路。
- **原生 `.strata` 路线（PolyStrata、`strata-q4-lite`）仍然只用一张卡。** 只有当它自己的 help 写了 `--device` 能接多个编号时
  才会用整组；在那之前，计划会写明一张卡，其余卡空着。
- **无密钥的局域网访问是刻意的方便模式，不是安全特性。** 能访问到那个地址的人都能调 API、都能用管理页。请只在信任的网络上使用；
  「要求密钥」会恢复 0.1.6 的规则。
- **ModelScope 是新的，Hugging Face 仍是默认。** 不是每个 Hugging Face 仓库在 ModelScope 上都有同样的编号，ModelScope 的副本
  也可能滞后或不同——这正是退回和指纹校验存在的原因：不同的文件会被拒绝，不会被悄悄接受。只有模型文件（先是 GGUF）可以来自
  ModelScope；原生包和引擎构建仍从 Hugging Face 和 GitHub 下载，Hub 搜索仍读 Hugging Face。
- **没有接入迅雷。** 不与迅雷或任何外部下载器集成，也不把链接交给它们。这需要先做合规审查（第三方下载器可以拿这些 URL、账号和流量
  做什么），目前还没做；复制链接仍是手动路径。
- **Linux 包没有签名。** `latest.json` 里的 SHA-256 加上 HTTPS 发布资产地址就是全部检查，所以发布页被入侵是剩下的风险；代码签名是
  另一件独立的工作。
- **没有 macOS 版本。**
