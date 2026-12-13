# Plinth 0.1.8 发布说明 / Release notes

[English](#english) · [中文](#中文)

---

## English

### Download and checksums

- Repository: `https://github.com/Scorp1o117/plinth`
- Release: `https://github.com/Scorp1o117/plinth/releases/tag/v0.1.8`
- Windows installer: `Plinth_0.1.8_x64-setup.exe` (Windows x64, per-user install, no administrator rights)
- Linux package: `Plinth_0.1.8_amd64.deb` (Ubuntu 24.04 or newer and derivatives, x86_64; Debian 13+)
- Linux package: `Plinth_0.1.8_amd64.AppImage` (x86_64, runs without installing)
- Checksums are on the release page. The Windows installer is not Authenticode-signed, so SmartScreen warns on first
  run; the Linux packages are not signed either.

Install it over 0.1.7 directly: settings, models, engine builds and the model library stay where they are, and nothing in
this version asks you to re-import or re-convert a model. The Linux packages still need **glibc 2.39 or newer** —
Ubuntu 24.04+ and Debian 13+; Debian 12 and older are not supported by this build. There is still no macOS build.

0.1.8 is six things: a shell that is the objects you manage, engine cards that say one line until you ask for more, a
model family you choose a file from and can switch while it runs, updates and engine files that a mirror may carry but
cannot change, ModelScope as a full model source, and one screen that checks every network source you use.

### The shell is the objects you manage

The navigation rail now lists the things a person works with — **workspace, models, engines, chat, monitor** — with
settings and help pinned at the bottom. The pages inside a view are its tabs (`#/models/downloaded` and
`#/models/find`, `#/monitor/live`, `#/monitor/api`, `#/monitor/bench`, `#/monitor/logs`), so "where am I" is one address.

- **Engines are their own page.** Installing, updating, rolling back, choosing the engine for the current model, extra
  engine folders and found builds all live on **engines**; the workspace keeps only the running state and the start
  button. An engine is no longer something you scroll past inside the Studio.
- **Prepare is contextual.** There is no "prepare" entry in the rail: preparation starts from the model (or the running
  model's next start) and is the same page every time, `#/prepare`, with the custom-configuration state at
  `#/prepare/config`. Prepare canonicalises its own addresses (`#/prepare/confirm` is written as `#/prepare`).
- **Old addresses keep working.** `#/tuning` → `#/prepare/config`, `#/assets` → `#/models/downloaded`, `#/logs` →
  `#/monitor/logs`, `#/feedback` → `#/help/feedback`, `#/monitor/hist` → `#/monitor/logs`, and an old Studio tab
  (`#/workspace/tuning`) lands on `#/prepare/config`. The address is replaced in the address bar, so Back does not
  bounce between the old and the new page; an unknown view falls back to the workspace.
- **The motion language stays.** The rail's selection glides, the pages keep the same small transitions, and
  `node tools/check-shell-motion.mjs` in the desktop crate is the check for it.
- **The /admin address is on screen.** The monitor and settings cards show the gateway's own management address
  (`remote_status`), so a person can reach the new `/admin` (below) without copying it from a document.

### Engine cards: one card, one line, and details behind a disclosure

The old engine list printed every note, the reason an engine was in the recommendation order and its whole package
list — a screenful of text at 1600 px — and a second install block repeated the same engine below it.

- Each engine is **one card**: name, state badge, a one-line summary and, when it is not installed, its own install
  button with a one-line plan (`2 packages · 2.41 GB`). The full note, the RAM label, the unlisted reason, the Basalt
  conversion notice and the per-package list move behind the card's existing **Details** disclosure.
- The separate install panel is gone; a running install keeps its bar and message inside the card. The recommended
  engine stays first and carries a **Recommended** badge; long warnings are not repeated on every card.
- **The segmented control moves only its pill.** Settings' segmented controls no longer animate their siblings: only the
  pill travels, only when the selection really changed, and a re-render or repeat sync places it without a transition.
  The tool that checks it is `tools/test-seg-motion.mjs`.

### A model family: several files, one model; choose the file, switch while it runs

A folder used to be a model when it held one set of weights, and everything else beside it was noise. A family can hold
quants, split shards, an `mmproj` projector, a per-layer (PLE) table and an MTP draft layer, and 0.1.8 treats it as one
model with several files.

- **Roles are named from the file name, for GGUFs too.** A folder with a model, an `*-MTP.gguf` sibling, an `MTP/`
  subfolder and a projector imports as **one** candidate; a folder of companions alone still names them instead of
  answering "no weights". The library row lists every file with its role, size and quantization, and only the model's
  bytes count in the size.
- **You choose the file.** A row with more than one model file opens a picker. Split shards stay one entry (drawn as one
  model with its part count and total size); companions are listed under "Attached to this model" and are never
  selectable. The chosen file is remembered per row in the desktop settings and becomes the current model, so the next
  use or switch opens with the same file.
- **Switch while running.** A new `instance_switch` command stops the running engine and loads the chosen file under the
  one switch gate and the engine host's operation lock; progress arrives as `instance://state`. A refusal is the start's
  own coded error, a switch while another is in flight is `already_loading` (409, the code `/v1` already used), and the
  action is offered in the Studio, the Chat page and each library row.
- **Use on the model already running opens it, it does not reload it.** "Use" on the loaded file (or the running file
  chosen in the picker) closes the picker and goes to the workspace; only a different file or the same file on another
  engine goes through the switch.
- **MTP is Auto or Off for llama.cpp too.** `Tuning::drafting` now drives llama.cpp as well: **Auto** (the default)
  pairs the MTP draft file in the model's own folder (or `MTP/`) and the launch carries `-md "<file>" --spec-type
  draft-mtp`; a family without a draft file starts cleanly without a drafter, and **Off** reads neither the file nor the
  model's MTP blocks. Parameters shows the choice and the command preview follows it. Nothing hardcodes off.

### Updates and engine files that a mirror cannot forge

In mainland China without a VPN GitHub is exactly what is blocked, so app updates and engine updates have to be able to
come through a mirror without trusting it more. The rule the update channel implements is: **a mirror may serve the
bytes, a mirror cannot change the bytes.**

- **`latest.json` is signed.** A detached minisign signature (`latest.json.minisig`) covers the exact bytes of the
  manifest, and its trusted comment names `file:latest.json` and the manifest's own `version`, so a signature cannot be
  paired with different bytes that happen to parse. The public key is published as `latest.json.pub` for a person
  checking by hand (`minisign -Vm latest.json -p latest.json.pub`).
- **Sources are ordered and the walk falls back.** The manifest is fetched through `update_sources` in order; a source
  that times out, answers a broken document or is stale is skipped and the next one is asked, and a **bad signature stops
  the walk** — it is not a reason to try somewhere else. A pending Windows manifest is re-verified at the next start;
  Linux verifies the signed SHA-256 and size before replacing anything. Packages are never served from Pages:
  `update_package_base` refuses the Pages host, which carries metadata only.
- **Downgrade, replay and stale manifests are refused.** The manifest cannot move a client backwards, an older
  `sequence`/`version` is not a replacement, and an unsigned or unverifiable manifest installs nothing on a client that
  embeds a key.
- **A real key is embedded in this build.** `PLINTH_UPDATE_MANIFEST_KEYS` carries the 0.1.8 metadata public key
  (key id `37BE07FC`), so this client requires a valid `latest.json.minisig` before it uses any URL or checksum. The
  0.1.5–0.1.7 clients do not know this key and still read the unsigned manifest; they are the migration window, not this
  build. The secret seed stays on the release machine and is never in the repository.
- **The update card renders the notes.** The notes are a small Markdown subset now, not raw markers: headings, bullets,
  bold and inline code render, everything is escaped first (the manifest is fetched over HTTPS but is not necessarily
  signed), and a link is shown as its text, never as an `href`.
- **Older clients keep reading the Linux entry.** `latest.json`'s `linux-x86_64` object carries the `url` and
  `signature` fields Tauri's updater requires even when it only wants Windows, so a 0.1.5/0.1.6 client parses the new
  manifest instead of refusing it.
- **Engine files go through the mirrors, and the signed engine list exists.** Every engine download (llama.cpp builds,
  the Strata control bundle, PolyStrata, Basalt) is fetched through `crates/plinth-engines/src/mirrors.rs` before the
  official address, with the checksum rules unchanged. `engine-manifest.json` (a minisign-signed list of the verified
  engine versions, with the SHA-256 of every file) is a further source: the signature is verified before anything is
  parsed, a rotation is adopted only from a document a trusted key signed, replay and expiry are refused, and a file
  whose manifest checksum contradicts a pin or another source is a conflict — nothing is downloaded. When GitHub's API
  cannot be read at all, the signed list is the last source and can be a complete target.

### ModelScope: search, files, plan, and an explicit address

ModelScope (`modelscope.cn`) is now a full model source beside Hugging Face: it can be searched, its repositories can be
probed, and a plan can be made from its files and hashes. Hugging Face stays the identity authority while it answers.

- **Search** goes through ModelScope's own OpenAPI (`GET /openapi/v1/models`, GGUF filter, downloads sort) into the same
  result shape as the Hugging Face search, Chinese queries go out as UTF-8, and the command line gets
  `plinth hub search QUERY --source auto|hf|modelscope`.
- **Repository detail and files** come from the OpenAPI detail, `revisions` for the commit and `repo/files` for paths,
  sizes and SHA-256 — plain files carry a digest too, unlike Hugging Face. The resolve URL honours `Range`, so a header
  read downloads a header, not a file.
- **Addresses** that name ModelScope work everywhere an address does: `modelscope:owner/name`, `modelrepo:owner/name`,
  `https://modelscope.cn/models/...` pages and `owner/name@rev`.
- **The probe is registry-neutral.** Variants, quantization, shards, `mmproj`, MTP/draft heads, PLE tables and memory
  plans read the same on a ModelScope layout. Native packs and engine builds stay Hugging Face/GitHub.
- **The plan names a source per file, and a mismatch falls back with a reason.** A ModelScope file serves bytes only when
  path, size and SHA-256 agree with the authority; a different hash, a missing file or no published digest falls back to
  the authority's source and the plan records why, never silently. `modelscope_only`, or an explicit ModelScope address,
  makes ModelScope the authority and locks the download to it. The downloader's expected SHA-256 is always the
  authority's, and a mismatch is quarantined after one retry from the next source.

### The network check: one screen for every source, and an order you choose

A person whose network blocks one source used to learn about it when a download, an install or an update failed, and the
failure text named one source. 0.1.8 makes that one screen.

- **Settings › Network, the "Network check" card,** probes, in parallel and with a short timeout, every source Plinth
  uses: the
  configured Hugging Face endpoints, the ModelScope bases, `api.github.com`, `github.com`, the configured GitHub mirrors
  and the update manifests the channel really reads (the GitHub release asset and the signed copy on Pages). Each row is
  one source with the address, the state, the HTTP status, the milliseconds and what to try: `ok`, `blocked`
  (timeout/refused/DNS/TLS), `wrong_address`, `throttled`, `needs_token`, `server_error` or `skipped`. The check never
  fails as a whole — an unreachable source is a row.
- **It suggests an order and changes nothing.** The recommendation rule is pure and tested from fixtures: usable sources
  first in their configured order, the rest after them; a Hugging-Face-only order becomes `modelscope_first` when only
  ModelScope answers (and the reverse); GitHub mirrors are reordered but never added or removed; nothing is narrowed
  when nothing was learned; every journey without a usable source adds its manual path (import a local model folder,
  copy the download links, install an engine from a file, update Plinth by hand), so the worst case is `offline` with
  four working paths and no dead end.
- **Only a click writes.** "Use this order" applies the suggestion through the ordinary `settings_set` validation and
  records `network_source: detected`; a hand edit records `manual`, and the screen says where the current order came
  from. A later check never claims or replaces either choice — it reads the lists, proposes and waits.
- **First start runs it quietly.** The welcome page runs the same check with a shorter timeout in the background, shows
  one short line and, when the suggestion differs, "use the suggested order" or "keep it for now"; the wizard's buttons
  work whether or not the check has answered. The result is kept in `desktop-ui.json`, so a later start does not probe
  again by itself.
- **Trust rules are untouched.** A probe sends no token, prints URLs without userinfo or query, and reads at most 2
  KiB (a captive portal answering `200 text/html` to `latest.json` is a wrong answer, not a working source). No source is
  added to any download; the checksums, signatures, sizes and host rules of the update and engine channels are the same
  as above.

### A managed /admin on the gateway

The gateway's own page at `/admin` was a status page. It is now the management surface for a Plinth running without the
desktop window in front of it, with a signed-in session instead of a key in the browser.

- **Session auth.** The management key is posted once to `/plinth/v1/admin/login` and answered with an `HttpOnly`,
  `SameSite=Strict` session cookie plus a CSRF token in the body; every request that changes something sends the token
  back in `x-plinth-csrf`. The key itself is compared in constant time and never stored, echoed or logged; a new login
  sweeps the old sessions; sessions have an idle timeout and an absolute lifetime, and logins are rate-limited per
  address. Same-origin and foreign-host checks stand, and a script can still use the bearer management key.
- **Dashboard.** Status (running model, engine, context, speed, port, uptime, version and bind address), the graphics
  cards, the most recent requests, and the model list with load/switch/stop and the engine to load with (default
  engine selectable). Load and switch stop the current generation, as the API already did.
- **Settings.** The library location, the default engine and per-engine check/update/rollback through the window's own
  update code (with the generation confirmation under the host lock), the proxy, LAN access (on/off, require a key,
  allow management, port), the download source order with the Hugging Face, ModelScope and GitHub mirror lists, the
  update mode and address, and the write-only secrets (Hugging Face token, ModelScope token, management key). A secret
  is never read back and the page never shows an existing one; a new management key ends the live sessions. Writing goes
  through the same `settings::set` validation as the desktop page, including the LAN refuse/rebind/save path, so a port
  change rebinds and the page reconnects.
- **Audit.** Every action made through the gateway — login, logout, settings changes (with the refused field), LAN
  changes, engine check/update/rollback, model load/switch/stop — is recorded with time, action, model, remote address,
  identity and result, and shown in a table (`/plinth/v1/admin/audit`); prompts and answers are not recorded, and no key
  or token ever appears in an entry.
- **No-key LAN mode keeps working.** When LAN access needs no key, the page needs no sign-in either, exactly as before.
  Before sign-in and while the gateway is unreachable the page shows a read-only explanation and a disabled form instead
  of empty controls, and the page is plain HTML/CSS/ES modules with a strict Content-Security-Policy and no third-party
  code.

### Fixes in 0.1.8

- **A failed start no longer locks the interface (#144).** A start that failed left an `error` record that has no
  process, but every guard tested "not stopped", so the engine list, the add-engine-folder button, the start action and
  Parameters stayed locked until a restart. `instanceBusy()` is now true only for `starting`, `running` and `stopping`; an
  `error` record shows the same error, "Try again" and the next-engine offer as before, and nothing refuses with "stop
  the current instance first".
- **An engine folder you already have is kept, not half-imported (#124).** A Basalt folder whose CUDA DLLs sit in
  `bin\` keeps them beside the build's executable after "Use this found engine" (a partial set is accepted and reported),
  the loader note names only the DLLs that are really missing, and the import links the other DLLs a release ships next
  to its exe. Strata's desktop app install folder (`strata-desktop.exe` with `control\`, `harness\`, `host\`, `node\`) is
  listed as found-not-usable with the reason and the folder engine packages live in, and when the engine package sits in
  `components\engine\<package>` the scan finds it and imports it with the app's own control bundle.
- **A model with no per-layer table is no longer refused (#165).** Plinth required a PLE table of every model on
  Strata's GGUF route and answered `strata_no_ple_source` for a `qwen35` file that simply has none. `--ple-gguf` is now
  passed only when the file has a table (or one was chosen); `qwen4exp` without a table is still refused with the same
  code and words. Strata's compatibility with such a file is not verified — the launch keeps the usual "only verified with
  Qwen4-35B-A3B" warning and the engine's own error is what a start shows.
- **Windows application control says what it is (#172, #173, #175).** A start refused by Smart App Control or a
  WDAC/AppLocker policy was "The engine did not start" with `os error 4551` buried in the log. It is now its own error
  with its own sentence, naming the policy and the fact that Plinth's engine builds are unsigned, with a quiet
  pre-flight line (read from Windows' own `VerifiedAndReputablePolicyState`) on the engine card, the prepare page and the
  tutorial's prepare-and-start step. The copy was corrected everywhere: Smart App Control has **no allowlist** (on,
  evaluation, off), an "allow the folder" rule belongs to a WDAC/AppLocker policy an administrator manages, and family
  editions of Windows have no policy editor; the remaining options (turn it off, add the rule if you administer the
  policy, or move the folder to a drive the policy does not cover) are each stated.
- **Three fixes from #179.** The PolyStrata bench no longer answers 404: it asks PolyStrata's own
  `/v1/chat/completions` (non-streamed, one message) instead of `/v1/completions`, reads `choices[0].message.content`,
  and treats a reasoning-only reply as a failure rather than output (#180). `status --json` and `/admin` no longer report
  an installed llama.cpp as missing — the program section asks llama.cpp for its own builds (#180). The management API
  and auto-load take every engine whose build is installed and whose files are prepared, instead of llama.cpp only: an
  unprepared model is refused with `409 needs_preparation` **before anything is stopped**, so a request never converts,
  installs or takes the running model down, and a native Basalt pack is never chosen by a request (#181). And a second
  start on the same data folder now raises the first Plinth's window instead of failing on the busy port: the lock is per
  data folder (not per app identifier), the second process touches no settings, starts no webview, engine or gateway,
  hands Windows' foreground right to the first and exits 0; two different data folders remain two independent
  installations, and the names are session-local so another Windows user or RDP session gets its own Plinth (#182).
- **The "API requests ask for no thinking" switch reaches a start and survives a save (#194, #211).** On, the Strata
  family's run config writes `reasoning_effort: "none"` **and** `thinking: "off"` (the controls Plinth ships read
  different keys) and Basalt's generated config writes `"reasoning-effort": "none"`; off, neither key is written and the
  engine's default stands, instead of the unconditional "thinking off" no switch could change. A `--reasoning-effort`
  argument you typed yourself still wins. llama.cpp honours it per request, the Strata family and Basalt at start (restart
  the engine), and the Settings hint now says which. The switch also re-renders checked after a save, because
  `settings::get()` returns the `api` section.
- **Hardware and firewall answers that were wrong or slow (#208).** `plinth hw` asks the native storage stack first —
  one IOCTL per fixed volume for its bus type, seek-penalty flag and model — and runs `Get-PhysicalDisk` only for a
  volume still unresolved, late enough to overlap the `nvidia-smi` calls, so the probe stays inside ADR 0002's 2 s
  budget (measured here at 78 ms, all three NVMe volumes named without PowerShell). `volumes.media_type` is `ok` when
  every fixed volume got a type from either source, and `degraded`/`missing` only mean a volume is really unknown.
  `plinth net` resolves the firewall program in one place: `--program`, else a `plinth-desktop.exe` beside the CLI, else
  a port-only rule; the pasted line quotes a path with spaces while the argv form keeps one bare value per argument, and
  the same path drives the status match, so an existing desktop rule reads as open.
- **PolyStrata `nvfp4` conversation memory, and a fit that follows the format (#216).** `nvfp4` (alias `fp4`) is
  offered as a cache type for PolyStrata only, at 0.5625 bytes per element per K or V plane
  (`head_dim / 2 + head_dim / 16`); Strata and llama.cpp refuse it in the plan with one sentence that names the format.
  A `--kv` or `--conversation-cache-mib` you put in the extra arguments is the effective value: Plinth writes no second
  copy, and the memory estimate uses your word. The conversation cache takes MiB or `auto`; unset writes no flag for
  PolyStrata (the engine sizes it from the RAM left after the model), Strata keeps its verified `0`, and `auto` is refused
  for Strata's GGUF route. `models fit` maps the effective KV format and counts only the layers that keep a cache (a
  Qwen4 file contributes its ten attention layers of forty; a hybrid header without the interval key is a note, not a
  guess). See the caveat below: this path was not run on real hardware.
  > **Correction (issue #288).** The sentence above about an *unset* conversation cache is wrong: PolyStrata does **not** size the
  > cache when the flag is absent. On `0.1.66-cuda13` — and on the `v0.2.20-poly.10/.11/.12` sources, which read the same — an absent
  > `--conversation-cache-mib` leaves the engine's own default, which is the cache **off**; only the word `auto` asks the engine to
  > size one. What Plinth does is unchanged: unset writes no flag, so the engine keeps its own default. Write `auto` when you want the
  > engine to size it.

### What is not in this version

- **Linux has no single instance yet (item 292).** The one-Plinth-per-data-folder rule above is Windows-only: it uses a
  named mutex and a hidden window, and the Linux build still starts a second process on the same profile. Two Plinths on
  one data folder will still fight over the gateway port on Linux.
- **The network check's rows were fixtures, and a real blocked network was not available.** Its screenshots and PASS/FAIL
  log (`docs/evidence/network-ux-018`) come from the demo backend, which answers with the real report shape and runs the
  real recommendation rule; no request left the machine. Whether `hf-mirror.com` really answers the API call the probe
  uses, whether `plinth.sc117.org/updates/latest.json` is reachable from a mainland China line, and how a real WebView2
  stack reports a middlebox reset are the open questions of `docs/network-audit-china-no-vpn.md` §9. The check also
  probes only the sources it names: `codeload.github.com`, `raw.githubusercontent.com` and the NVIDIA hosts some engine
  assets need are not probed, and a green row means "this base answered", not "every model there can be planned". No
  region is inferred, and nothing is switched without a click.
- **`nvfp4` was not run on real hardware.** The `nvfp4` KV path, the engine-side conversation-cache sizing and the new
  layer counting in `models fit` are covered by unit tests and by preview-equals-launch argument tests only: there was no
  Qwen4 file and no PolyStrata build on the machine, so the engine's own Qwen4/SM80+ refusal was read in its source, not
  seen.
- **The signed engine list has a test key and no published document.** `PINNED_KEYS` holds a test key so the repository's
  fixtures can be signed, and no `engine-manifest.json` is published under the `engine-manifest` tag yet. Until it is,
  Plinth says "the signed engine list could not be fetched" and falls back to `api.github.com` exactly as before — no
  regression, and no new failure. Strata, PolyStrata and Basalt get their checksums from the list when release
  information came through a mirror, but they have no signed-list-only resolution path yet.
- **The old clients are the migration window.** The 0.1.8 build embeds the new metadata key and refuses an unsigned
  manifest; 0.1.5–0.1.7 do not know signatures and keep reading the unsigned form until they update. `latest.json` must
  be published together with `latest.json.minisig` on the release and on Pages for the new channel to work.
- **Strata's context can still exceed the model's trained window.** The two-card sizing from 0.1.7 is unchanged: the
  GGUF's own maximum is what Plinth caps at, while the engine treats a smaller window as trained unless rope scaling is
  passed, and it warns. Capping the context or passing `--rope-scaling yarn --rope-scale 2.15` is still a follow-up; this
  version does neither.
- **The MXFP8 Basalt catalog is not in this build.** Basalt's requantisation table still decides what a build can read,
  and the MXFP8 entries are not part of this branch.
- **ModelScope's own limits are ModelScope's.** `repo/files` caps at 3000 entries and truncates silently (the client
  walks folders, so a single folder with more than 3000 direct entries cannot be enumerated), search is one page per
  registry, safetensors-variant discovery stays Hugging Face (ModelScope has no `base_model:quantized:` relation), and
  native packs and engine builds are still Hugging Face/GitHub downloads. There are no live-network tests in CI: the
  live smoke against `modelscope.cn` was manual.
- **The installers are still unsigned.** The Windows installer has no Authenticode signature (SmartScreen warns on first
  run) and the Linux packages are unsigned as well, with the SHA-256 on the release page as their whole integrity check.
- **There is still no macOS build.**

---

## 中文

### 下载与校验

- 仓库：`https://github.com/Scorp1o117/plinth`
- 发布页：`https://github.com/Scorp1o117/plinth/releases/tag/v0.1.8`
- Windows 安装包：`Plinth_0.1.8_x64-setup.exe`（Windows x64，按当前用户安装，不需要管理员权限）
- Linux 包：`Plinth_0.1.8_amd64.deb`（Ubuntu 24.04 及更新版本与其衍生版，x86_64；Debian 13+）
- Linux 包：`Plinth_0.1.8_amd64.AppImage`（x86_64，免安装直接运行）
- 校验和在发布页里。Windows 安装包没有 Authenticode 代码签名，首次运行会弹出 SmartScreen 警告；Linux 包也没有签名。

可以直接覆盖 0.1.7 安装：设置、模型、引擎构建和模型库都留在原处，这个版本不会让任何模型重新导入或重新转换。Linux 包仍然需要
**glibc 2.39 或更新**——Ubuntu 24.04+ 和 Debian 13+；Debian 12 及更早的版本跑不了这个构建。仍然没有 macOS 版本。

0.1.8 是六件事：一个以「你管理的东西」为导航的界面、一张只写一行的引擎卡、一个可以挑文件并在运行中切换的模型家族、镜像能送字节但改不了的更新与引擎文件、作为完整模型来源的 ModelScope，以及一屏检查你用到的全部网络来源。

### 界面就是你管理的那些东西

导航栏现在列的是人要处理的东西——**工作台、模型、引擎、聊天、监控**——设置和帮助钉在底部。一个视图里的页面是它的标签
（`#/models/downloaded` 与 `#/models/find`、`#/monitor/live`、`#/monitor/api`、`#/monitor/bench`、`#/monitor/logs`），
所以「我在哪」就是一个地址。

- **引擎有自己的页面。** 安装、更新、回滚、为当前模型选引擎、额外的引擎文件夹和发现的构建都在**引擎**页；工作台只留运行状态和
  启动按钮。引擎不再是要在 Studio 里往下滚才能看到的东西。
- **准备是上下文的。** 导航栏里没有「准备」入口：准备从模型（或运行中模型的下一次启动）进入，每次都是同一个页面 `#/prepare`，
  自定义配置状态在 `#/prepare/config`。准备页会把自己的地址规范化（`#/prepare/confirm` 写成 `#/prepare`）。
- **旧地址仍然能用。** `#/tuning` → `#/prepare/config`、`#/assets` → `#/models/downloaded`、`#/logs` → `#/monitor/logs`、
  `#/feedback` → `#/help/feedback`、`#/monitor/hist` → `#/monitor/logs`，旧的 Studio 标签（`#/workspace/tuning`）落到
  `#/prepare/config`。地址栏里的地址会被替换，所以「后退」不会在旧页和新页之间来回跳；不认识的视图回到工作台。
- **动效语言保持不变。** 导航栏的选中状态滑过去，页面保留同样的小过渡，desktop crate 里的 `node tools/check-shell-motion.mjs`
  就是它的检查。
- **`/admin` 的地址在界面上。** 监控页和设置页的卡片会显示网关自己的管理地址（来自 `remote_status`），所以不用从文档里复制就能打开
  下面的新 `/admin`。

### 引擎卡：一张卡、一行字，详情收在展开里

旧的引擎列表会打印每一条说明、引擎在推荐顺序里的原因和整个安装包列表——1600 px 宽也是一屏文字——列表下面还有第二块安装区把同一个引擎
再出现一次。

- 每个引擎现在是**一张卡**：名字、状态徽章、一行摘要，以及未安装时的安装按钮和一行计划（`2 packages · 2.41 GB`）。完整说明、
  内存标注、未列出原因、Basalt 转换提示和逐包列表都收进卡片原有的**详情**展开里。
- 单独的安装面板没了；正在跑的安装把进度条和消息留在卡片里。推荐引擎仍然排第一并带**推荐**徽章；长警告不再在每张卡上重复。
- **分段控件只动它的那一块。** 设置里的分段控件不再带动兄弟项：只有滑块移动，而且只在选择真的变了时移动；重绘或重复同步时直接落位、
  不带过渡。检查它的工具是 `tools/test-seg-motion.mjs`。

### 模型家族：多个文件、一个模型；挑文件，运行中也能切

以前一个文件夹里只有一套权重才算模型，旁边的文件都是噪音。一个家族可以有多个量化、分片、一个 `mmproj` 投影、一张逐层（PLE）表和
一层 MTP 草稿，0.1.8 把它当作一个模型、多个文件来处理。

- **文件角色按文件名判定，GGUF 也一样。** 一个文件夹里有模型、旁边的 `*-MTP.gguf`、一个 `MTP/` 子目录和一个投影时，导入成**一个**
  候选；只有伴随文件的文件夹仍然会把它们列出来，而不是回答「没有权重」。模型库的每一行列出每个文件及其角色、大小和量化，而只有模型
  本身的字节计入大小。
- **文件由你挑。** 一行里有多个模型文件时会打开选择器。分片仍是一条（画成一个模型，带分片数和总大小）；伴随文件列在「附加到这个模型」
  下面，永远不可选。挑选的文件按行记在桌面设置里并成为当前模型，所以下一次使用或切换还是同一个文件。
- **运行中切换。** 新命令 `instance_switch` 会在同一个切换闸门和引擎宿主的操作锁下停掉运行中的引擎并加载选中的文件，进度通过
  `instance://state` 到达。被拒绝时就是启动自己的带码错误，而另一个切换正在进行时是 `already_loading`（409，`/v1` 早就在用的码），
  Studio、聊天页和每个模型库行都提供这个动作。
- **对已经在跑的模型点「使用」是打开它，不是重新加载它。** 对已加载的文件（或在选择器里选中的正在运行的文件）点「使用」会关掉选择器
  并回到工作台；只有另一个文件、或同一个文件换一个引擎，才走切换。
- **llama.cpp 的 MTP 也是「自动 / 关」。** `Tuning::drafting` 现在同样驱动 llama.cpp：**自动**（默认）会配上模型自己文件夹里
  （或 `MTP/` 里）的 MTP 草稿文件，启动参数带 `-md "<file>" --spec-type draft-mtp`；没有草稿文件的家族干净地启动、不带草稿，
  **关**则两个都不读。参数页显示这个选择，命令预览跟着它走。没有任何地方硬编码「关」。

### 镜像能送字节、改不了的更新与引擎文件

在中国大陆没有 VPN 时，GitHub 正是被挡的那个，所以应用更新和引擎更新必须能经由镜像到达，又不能因此更信任镜像。这个更新通道实现的规则是：
**镜像可以送字节，镜像不能改字节。**

- **`latest.json` 有签名。** 一个分离的 minisign 签名（`latest.json.minisig`）覆盖清单的精确字节，它的 trusted comment 写明
  `file:latest.json` 和清单自己的 `version`，所以签名无法配到另一份碰巧能解析的字节上。公钥发布为 `latest.json.pub`，供人手工核对
  （`minisign -Vm latest.json -p latest.json.pub`）。
- **来源是有序的，走不通就退到下一个。** 清单按 `update_sources` 的顺序去取；超时、文档坏了或过期的来源会被跳过并问下一个，而
  **签名不对会停下整条走链**——那不是一个换地方再试的理由。Windows 待安装的清单在下一次启动时重新校验；Linux 在替换任何东西之前核对签名
  清单里的 SHA-256 和大小。安装包永远不从 Pages 来：`update_package_base` 拒绝 Pages 主机，Pages 只送元数据。
- **降级、重放和过期清单都会被拒绝。** 清单不能让客户端倒退，更旧的 `sequence`/`version` 不是替代品，而嵌了公钥的客户端不会安装任何
  未签名或无法校验的清单。
- **这个构建嵌入了真正的公钥。** `PLINTH_UPDATE_MANIFEST_KEYS` 带的是 0.1.8 的元数据公钥（key id `37BE07FC`），所以本客户端在使用任何
  URL 或校验值之前都要求有效的 `latest.json.minisig`。0.1.5–0.1.7 客户端不认识这把钥匙，仍然读未签名清单；迁移窗口是它们，不是这个构建。
  私钥只留在发布机上，绝不进仓库。
- **更新卡会渲染发布说明。** 发布说明现在是一个小的 Markdown 子集，而不再是原始标记：标题、列表、加粗和行内代码会渲染，所有内容先转义
  （清单经 HTTPS 取来但不一定有签名），链接显示为它的文字，绝不作为 `href`。
- **旧客户端仍然读得懂 Linux 项。** `latest.json` 的 `linux-x86_64` 对象带上 Tauri 更新器要求的 `url` 和 `signature` 字段——
  即使它只想要 Windows——所以 0.1.5/0.1.6 客户端能解析新清单而不是拒绝它。
- **引擎文件全部走镜像，签名引擎清单也已经存在。** 每个引擎下载（llama.cpp 构建、Strata 控制包、PolyStrata、Basalt）都先经
  `crates/plinth-engines/src/mirrors.rs` 再去官方地址，校验规则不变。`engine-manifest.json`（一份 minisign 签名的、已验证引擎版本的
  清单，带每个文件的 SHA-256）是又一个来源：签名在解析任何内容之前先校验，密钥轮换只从受信任密钥签过的文档里采纳，重放和过期会被拒绝，
  清单校验值与内置固定值或另一个来源矛盾时算冲突——什么都不会下载。GitHub 的 API 完全读不到时，签名清单是最后的来源，可以是完整的目标。

### ModelScope：搜索、文件、计划，以及明确的地址

ModelScope（`modelscope.cn`）现在是 Hugging Face 旁边的完整模型来源：可以搜索、可以探测仓库、可以从它的文件和哈希做出计划。Hugging Face
在能回答时仍然是身份权威。

- **搜索**走 ModelScope 自己的 OpenAPI（`GET /openapi/v1/models`，GGUF 过滤、按下载排序），映射成与 Hugging Face 搜索相同的结果形状，
  中文查询按 UTF-8 发出，命令行多了 `plinth hub search QUERY --source auto|hf|modelscope`。
- **仓库详情和文件**来自 OpenAPI 详情、`revisions` 取提交和 `repo/files` 取路径、大小与 SHA-256——普通文件也带摘要，不像 Hugging Face。
  resolve 地址支持 `Range`，所以读文件头只下载文件头。
- **指名 ModelScope 的地址**在所有能用地址的地方都能用：`modelscope:owner/name`、`modelrepo:owner/name`、
  `https://modelscope.cn/models/...` 页面和 `owner/name@rev`。
- **探测是与注册表无关的。** 变体、量化、分片、`mmproj`、MTP/草稿头、PLE 表和显存计划在 ModelScope 的布局上读出来是一样的。原生包和引擎构建
  仍然走 Hugging Face/GitHub。
- **计划按文件写明来源，不一致就带着原因退回。** 只有当路径、大小和 SHA-256 与权威一致时，ModelScope 的文件才提供字节；哈希不同、文件缺失
  或没有发布摘要时退回权威的来源，计划逐条记录原因，绝不悄悄接受。`modelscope_only`，或一个明确的 ModelScope 地址，让 ModelScope 成为权威
  并把下载锁定到它。下载器期望的 SHA-256 始终来自权威，不匹配时从下一个来源重试一次，然后隔离。

### 网络检查：一屏看全部来源，顺序由你决定

网络挡掉一个来源时，以前要等到下载、安装或更新失败才知道，而失败文字只提到一个来源。0.1.8 把这件事变成一屏。

- **设置 › 网络里的「网络诊断」卡片**会并行、以很短的超时探测 Plinth 用到的每个来源：配置的 Hugging Face 地址、ModelScope 基地址、`api.github.com`、
  `github.com`、配置的 GitHub 镜像，以及这个通道真正读取的更新清单（GitHub 发布资产和 Pages 上的签名副本）。每一行是一个来源，带地址、
  状态、HTTP 状态码、毫秒数和可以怎么办：`ok`、`blocked`（超时/拒绝/DNS/TLS）、`wrong_address`、`throttled`、`needs_token`、
  `server_error` 或 `skipped`。检查本身永远不会整体失败——连不上的来源就是一行。
- **它只建议一个顺序，什么都不改。** 推荐规则是纯函数并由固定样本测试：可用的来源按配置顺序排在前面，其余排在后面；只有 ModelScope 能答时，
  「只用 Hugging Face」的顺序变成 `modelscope_first`（反过来也一样）；GitHub 镜像只重排，绝不新增或删除；什么都没学到时不缩小任何范围；
  每一段没有可用来源的旅程都附上它的手动路径（导入本地模型文件夹、复制下载链接、从文件安装引擎、手动更新 Plinth），所以最坏情况是 `offline`
  加四条能走的路，没有死胡同。
- **只有点击才会写入。** 「用这个顺序」走普通的 `settings_set` 校验并记录 `network_source: detected`；手工修改记录 `manual`，界面会说明
  当前顺序从哪里来。之后的检查永远不会占有或替换其中任何一种选择——它只读列表、建议、然后等。
- **首次启动会安静地跑一次。** 欢迎页在后台用更短的超时跑同一个检查，显示一行短说明，建议不同时给出「用建议的顺序」或「先保持现状」；
  向导的按钮不管检查有没有答完都能用。结果记在 `desktop-ui.json` 里，所以之后的启动不会自己再探测一次。
- **信任规则没有被改动。** 探测不带任何令牌，打印的 URL 不含 userinfo 和查询串，最多读 2 KiB（一个对 `latest.json` 回答 `200 text/html`
  的强制门户是错误答案，不是可用来源）。任何下载都没有新增来源；更新和引擎通道的校验值、签名、大小和主机规则与上面一致。

### 网关上的托管 /admin

网关自己的 `/admin` 页以前只是一个状态页。现在它是「Plinth 在没有桌面窗口挡在前面时」的管理界面，用登录会话而不是把密钥放进浏览器。

- **会话认证。** 管理密钥只向 `/plinth/v1/admin/login` 提交一次，回答是一个 `HttpOnly`、`SameSite=Strict` 的会话 cookie 和响应体里的
  CSRF 令牌；每个会改东西的请求都在 `x-plinth-csrf` 里带回这个令牌。密钥本身用常量时间比较，绝不保存、回显或写日志；新登录会清掉旧会话；
  会话有空闲超时和绝对寿命，登录按地址限速。同源和外部 Host 检查照旧，脚本仍然可以用 bearer 管理密钥。
- **看板。** 状态（运行中的模型、引擎、上下文、速度、端口、运行时间、版本和监听地址）、显卡、最近的请求，以及带加载/切换/停止和加载引擎
  （可选默认引擎）的模型列表。加载和切换会停掉当前生成，和 API 一直以来的行为一样。
- **设置。** 模型库位置、默认引擎和逐引擎的检查/更新/回滚（走窗口自己的更新代码，代次确认在宿主锁下）、代理、局域网访问（开/关、要求密钥、
  允许管理、端口）、下载来源顺序与 Hugging Face、ModelScope、GitHub 镜像列表、更新方式和地址，以及只写的密钥（Hugging Face 令牌、
  ModelScope 令牌、管理密钥）。密钥永远读不回来，页面也永远不显示已有的密钥；新的管理密钥会结束现存的会话。写入走与桌面设置页相同的
  `settings::set` 校验，包括局域网拒绝/重绑/保存路径，所以改端口会重绑，页面会重连。
- **操作记录。** 每个通过网关做的动作——登录、登出、设置修改（含被拒绝的字段）、局域网改动、引擎检查/更新/回滚、模型加载/切换/停止——
  都记录时间、动作、模型、来源地址、身份和结果，并在一个表格里显示（`/plinth/v1/admin/audit`）；提示词和回答不记录，任何密钥或令牌都不会
  出现在记录里。
- **无密钥的局域网模式照常可用。** 局域网访问不需要密钥时，页面也不需要登录，和以前一样。登录前以及网关连不上时，页面显示只读说明和禁用的
  表单，而不是空的控件；页面是纯 HTML/CSS/ES 模块，带严格的 Content-Security-Policy，没有第三方代码。

### 0.1.8 的修复

- **失败的启动不再锁住界面（#144）。** 启动失败会留下一条没有进程的 `error` 记录，但每个守卫判断的都是「不是 stopped」，所以引擎列表、
  添加引擎文件夹按钮、启动动作和参数页一直锁着，直到重启。`instanceBusy()` 现在只对 `starting`、`running`、`stopping` 为真；`error`
  记录照旧显示同一个错误、「再试一次」和换一个引擎的建议，也不再有任何「先停止当前实例」的拒绝。
- **已有的引擎文件夹会被保留，而不是半途导入（#124）。** CUDA DLL 在 `bin\` 里的 Basalt 文件夹，在「使用这个发现的引擎」之后会把它们
  留在构建的可执行文件旁边（不完整的集合会被接受并如实报告），加载器说明只列出真正缺失的 DLL，导入还会把发行包放在 exe 旁边的其他 DLL
  一起链接。Strata 桌面应用自己的安装目录（`strata-desktop.exe` 加 `control\`、`harness\`、`host\`、`node\`）会作为「发现了但还用不了」
  列出，并写明原因和引擎包真正所在的目录；引擎包确实在 `components\engine\<package>` 里时，扫描会找到它并用应用自己的控制包导入。
- **没有逐层表的模型不再被拒绝（#165）。** Plinth 以前要求 Strata GGUF 路线上的每个模型都有 PLE 表，对一个根本没有的 `qwen35` 文件回答
  `strata_no_ple_source`。现在只有文件确实有表（或你选了一张）时才传 `--ple-gguf`；没有表的 `qwen4exp` 仍然用同样的码和同样的文字被拒绝。
  Strata 对这类文件的兼容性没有被验证——启动仍然带「只用 Qwen4-35B-A3B 验证过」的警告，引擎自己的错误就是启动时看到的内容。
- **Windows 应用控制策略会说清楚它是什么（#172、#173、#175）。** 被 Smart App Control 或 WDAC/AppLocker 策略拒绝的启动以前只是
  「引擎没有启动」，`os error 4551` 埋在日志里。现在是它自己的错误、自己的句子，写明是策略、以及 Plinth 的引擎构建没有签名，并在引擎卡、
  准备页和教程的准备并启动步骤上从 Windows 自己的 `VerifiedAndReputablePolicyState` 读一条安静的前置提示。文案在所有地方都纠正了：
  Smart App Control **没有允许清单**（开、评估、关），「给文件夹加允许规则」属于管理员管理的 WDAC/AppLocker 策略，Windows 家庭版没有
  策略编辑器；剩下的选择（关掉它、如果你管理策略就加那条规则、或者把文件夹移到策略覆盖不到的盘）都逐条写明。
- **#179 的三处修复。** PolyStrata 的跑分不再 404：它向 PolyStrata 自己的 `/v1/chat/completions`（非流式、一条消息）提问，而不是
  `/v1/completions`，读 `choices[0].message.content`，只有推理没有回答的回复算失败而不是输出（#180）。`status --json` 和 `/admin`
  不再把已安装的 llama.cpp 报成缺失——程序部分向 llama.cpp 要它自己的构建（#180）。管理 API 和自动加载接受每个「构建已安装、文件已准备」的
  引擎，而不再只有 llama.cpp：没准备的模型在**停掉任何东西之前**就以 `409 needs_preparation` 被拒绝，所以一个请求永远不会转换、安装或把
  正在跑的模型拉下来，而请求也永远不会选择原生 Basalt 包（#181）。同一个数据目录的第二次启动现在会把第一个 Plinth 的窗口提到前面，而不是
  在端口被占时失败：锁按数据目录（不是按应用标识）划分，第二个进程不碰设置、不起 webview、引擎或网关，把 Windows 的前台权交给第一个然后
  exit 0；两个不同的数据目录仍然是两套独立安装，名字都在会话命名空间里，所以另一个 Windows 用户或 RDP 会话得到的是自己的 Plinth（#182）。
- **「API 请求默认不思考」开关能到达启动，也能在保存后保留（#194、#211）。** 打开时，Strata 家族的运行配置写 `reasoning_effort: "none"`
  **和** `thinking: "off"`（Plinth 带的两个控件读不同的键），Basalt 生成的配置写 `"reasoning-effort": "none"`；关闭时两个键都不写，
  引擎自己的默认生效，而不是那个任何开关都改不动的「永远 thinking off」。你自己在额外参数里写的 `--reasoning-effort` 仍然优先。llama.cpp
  按请求遵守，Strata 家族和 Basalt 在启动时遵守（重启引擎），设置里的提示现在说明了这一点。这个开关在保存后也仍然显示为打开，因为
  `settings::get()` 会返回 `api` 段。
- **以前错误或慢的硬件与防火墙答案（#208）。** `plinth hw` 先问原生存储栈——每个固定卷一次 IOCTL，拿到总线类型、寻道惩罚标志和型号——
  只对还没解析出来的卷才跑 `Get-PhysicalDisk`，而且晚到足以与 `nvidia-smi` 调用重叠，所以探测留在 ADR 0002 的 2 秒预算内（这台机器上
  实测 78 ms，三个 NVMe 卷都由存储栈命名、没有退回 PowerShell）。每个固定卷都从任一来源拿到了类型时 `volumes.media_type` 才是 `ok`，
  `degraded`/`missing` 只表示某个卷确实未知。`plinth net` 在一个地方解析防火墙程序：`--program`，否则 CLI 旁边的 `plinth-desktop.exe`，
  否则只按端口的规则；复制出来的命令会给带空格的路径加引号，而 argv 形式仍然每个参数一个裸值，同一个路径驱动状态匹配，所以已有的桌面规则
  会读成已放行。
- **PolyStrata 的 `nvfp4` 对话内存，以及跟随格式的显存估算（#216）。** `nvfp4`（别名 `fp4`）只作为 PolyStrata 的缓存类型提供，每个 K 或 V
  平面每元素 0.5625 字节（`head_dim / 2 + head_dim / 16`）；Strata 和 llama.cpp 在计划里用一句点名这个格式的话拒绝它。你在额外参数里写的
  `--kv` 或 `--conversation-cache-mib` 就是生效值：Plinth 不再写第二份，显存估算也用你的写法。对话缓存接受 MiB 或 `auto`；不设时
  PolyStrata 不写这个参数（引擎按模型加载后剩下的内存自己定），Strata 保留它验证过的 `0`，而 `auto` 在 Strata 的 GGUF 路线上被拒绝。
  `models fit` 按生效的 KV 格式映射，并且只计保留缓存的层（一个 Qwen4 文件在四十层里贡献它的十个注意力层；没有区间键的混合头是一条提示，
  不是猜测）。注意下面的说明：这条路径没有在真实硬件上跑过。
  > **更正（issue #288）。** 上面关于*不设*对话缓存的那句话是错的：PolyStrata 在参数缺失时**不会**自己分配缓存。在 `0.1.66-cuda13`
  > 以及源码一致的 `v0.2.20-poly.10/.11/.12` 上，缺少 `--conversation-cache-mib` 时引擎保持自己的默认值，也就是缓存**关闭**；只有写
  > `auto` 才会让引擎自己分配。Plinth 的行为没有变：不设就不写这个参数，引擎沿用自己的默认值。想让引擎自己分配，就显式写 `auto`。

### 这个版本没有的

- **Linux 还没有单实例（条目 292）。** 上面「一个数据目录一个 Plinth」的规则只适用于 Windows：它用命名互斥量和隐藏窗口，Linux 构建在同一
  个配置上仍然会起第二个进程。Linux 上同一个数据目录的两个 Plinth 仍然会抢网关端口。
- **网络检查的行是固定样本，真实被墙的网络这次没有。** 它的截图和 PASS/FAIL 日志（`docs/evidence/network-ux-018`）来自演示后端，那个后端
  用真实的报告形状作答、跑真实的推荐规则；没有任何请求离开这台机器。`hf-mirror.com` 是否真的能回答探测用的那个 API 调用、
  `plinth.sc117.org/updates/latest.json` 在中国大陆的线路上是否可达、真实的 WebView2 网络栈如何报告中间盒重置，仍然是
  `docs/network-audit-china-no-vpn.md` §9 的开放问题。检查也只探测它列出的来源：`codeload.github.com`、`raw.githubusercontent.com`
  和部分引擎资产需要的 NVIDIA 主机不在其中，而一行绿色只表示「这个基地址答话了」，不表示「那里每个模型都能计划」。不推断地区，不点击就
  什么都不切换。
- **`nvfp4` 没有在真实硬件上跑过。** `nvfp4` 的 KV 路径、引擎侧的对话缓存大小和 `models fit` 新的逐层计数只有单元测试和
  「预览等于启动参数」的测试覆盖：机器上没有 Qwen4 文件、也没有 PolyStrata 构建，所以引擎自己的 Qwen4/SM80+ 拒绝是在源码里读到的，
  不是看到的。
- **签名引擎清单是用测试密钥签的，而且还没有发布文档。** `PINNED_KEYS` 里放的是测试密钥，好让仓库里的固定样本能被签名；
  `engine-manifest` 标签下还没有发布 `engine-manifest.json`。在它发布之前，Plinth 会说「取不到签名引擎清单」并按原样退回
  `api.github.com`——没有退步，也没有新的失败。Strata、PolyStrata 和 Basalt 在发布信息经镜像到达时会从清单里取校验值，但它们还没有
  「只靠签名清单」的解析路径。
- **迁移窗口在旧客户端那一侧。** 0.1.8 构建嵌入新的元数据公钥，拒绝未签名清单；0.1.5–0.1.7 不认识签名，会继续读未签名形式直到更新。
  `latest.json` 必须和 `latest.json.minisig` 一起发布到发布页和 Pages，新的更新通道才会工作。
- **Strata 的上下文仍然可能超过模型的训练窗口。** 0.1.7 的双卡取值方式没有变：Plinth 上限取 GGUF 自己声明的最大值，而引擎在没有传 rope
  缩放时把更小的窗口当作训练窗口，并给出警告。把上下文收进训练窗口或传 `--rope-scaling yarn --rope-scale 2.15` 仍然是后续工作；这个版本
  两件都不做。
- **MXFP8 的 Basalt 目录不在这个构建里。** Basalt 的重新量化表仍然决定一个构建能读什么，MXFP8 的条目不属于这个分支。
- **ModelScope 自己的限制还是 ModelScope 的。** `repo/files` 上限 3000 条并且会静默截断（客户端按文件夹走，所以单个文件夹超过 3000 个直接
  条目时无法枚举），搜索每个注册表只有一页，safetensors 变体的发现仍留在 Hugging Face（ModelScope 没有 `base_model:quantized:` 关系），
  原生包和引擎构建仍然从 Hugging Face/GitHub 下载。CI 里没有真实网络测试：对 `modelscope.cn` 的实时冒烟是手工做的。
- **安装包仍然没有签名。** Windows 安装包没有 Authenticode 签名（首次运行会弹 SmartScreen），Linux 包也没有签名，发布页上的 SHA-256 就是
  它们的全部完整性检查。
- **仍然没有 macOS 版本。**
