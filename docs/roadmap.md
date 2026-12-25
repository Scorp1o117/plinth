# Plinth roadmap and version document

This is the one document that says what has shipped, what the next version is meant to contain, and what
was deferred. The release notes of a version say what its installer does; this page keeps the line between
versions visible, so work that slips does not quietly disappear.

**Policy:** after every release, add that version here with its release-notes link and write the next
version's scope at the top of "Planned" once it is public. A deferred item moves to "Backlog" with the reason it waits; it is
not deleted.

- Current release: **0.2.2** (tag `v0.2.2`, 2026-12-24, [release notes](https://github.com/Scorp1o117/plinth/releases/tag/v0.2.2)). `main` may hold later work that
  is not released yet.
- Release notes in this folder: [0.1.0](release-notes-0.1.0.md) · [0.1.1](release-notes-0.1.1.md) · [0.1.2](release-notes-0.1.2.md) · [0.1.5](release-notes-0.1.5.md) · [0.1.6](release-notes-0.1.6.md) · [0.1.7](release-notes-0.1.7.md) · [0.1.8](release-notes-0.1.8.md) · [0.1.9](release-notes-0.1.9.md) · [0.1.10](release-notes-0.1.10.md) · [0.1.11](release-notes-0.1.11.md).
  From 0.1.12 on they are on the [releases page](https://github.com/Scorp1o117/plinth/releases) only.

## Shipped

### 0.1.0 — [release notes](release-notes-0.1.0.md)

The first public release, Windows x64, per-user install.

- The desktop app and `plinth.exe`: find a model on Hugging Face, judge whether this PC can run it (file
  headers only, no download), download it, start it, and serve it at the fixed `http://127.0.0.1:17870/v1`.
- First-run tutorial, a browser-free UI in Simplified Chinese and English, the live monitor, remote access
  off by default, and feedback with a redacted diagnostics bundle.
- Four engines: llama.cpp, Strata, PolyStrata and Basalt (Qwen4-35B-A3B verified on one NVIDIA PC), with
  one-click engine updates and an automatic start-up test that falls back to the old build.
- App self-update, migration from the 0.3.x prototype, third-party notices, and the static website.

### 0.1.1 — [release notes](release-notes-0.1.1.md)

- Models whose files stay on another volume import in place and run (no hard-link hang).
- Pictures: the Strata GGUF route and PolyStrata can hand images to the engine; a Strata native pack reads
  images on NVIDIA when both the engine and the control say they can (never by version number); Basalt
  conversion can fold the vision tower into a pack.
- MTP tiers are identified by content, not only by file name and size; the old MTP weights can be upgraded
  in place, and MTP upgrades find models imported from another disk.
- Strata control and engine 0.1.77 (AMD stays 0.1.76), Basalt native-pack hints on the model card, lock
  folder cleanup, dialogs that fit at any display scaling, and notifications that name Plinth.

### 0.1.2 — [release notes](release-notes-0.1.2.md)

- Strata engine packs unpack again: every member of the concatenated multi-member gzip is read, and the
  space check adds all members up.
- The installer updates or repairs in place; a newer installation is refused by the setup (exit code 1 in
  silent and passive modes), and the Chinese page shows real versions instead of a `[VERSION]` placeholder.
- The window follows the display scaling: the first size and the minimum come from the work area, and the
  Continue-download dialog keeps its buttons on screen while its body scrolls.
- A local folder whose name has a space is a model again, and an imported `.basalt` pack is a model; the
  update card says what changed; the Settings cards fill both columns; the update smoke test and CLI hints
  read a model imported from another volume.

### 0.1.5 — [release notes](release-notes-0.1.5.md)

Linux platform adaptation (first Linux release) plus the library, Studio and feedback work below.

- **Linux (x86_64), first release.** The desktop app and CLI ship as a `.deb` and an AppImage built on
  Ubuntu CI; the engine catalogs carry Linux packages (llama.cpp, Strata, PolyStrata, Basalt CUDA builds)
  with install and start on Linux, and GPU detection reads `/sys/class/drm` (AMD/Intel named from PCI ids,
  AMD VRAM from sysfs, NVIDIA from `nvidia-smi`). First-release limits: the packages are unsigned, the
  in-app updater does not cover the Linux packages yet, the AppImage needs FUSE or
  `--appimage-extract-and-run`, and Linux engine start is not exercised on real hardware. No macOS build.
- **Models and library.** Native Strata/Basalt packs import from pinned Hugging Face links; a parent folder
  imports as the models it holds and a collection can be split, with a model's files stopping at the next
  model; a model can be removed, optionally sending its source files to the Recycle Bin; engine folders list
  builds already on the PC (upstream Strata and official Basalt release layouts included) and use one only
  after the start-up test passes; family icons on cards and rows; the Basalt pack line only on the pack's own
  model; the multimodal state shown with a warning when a vision GGUF has no projector; a manual PLE choice,
  downloader-renamed shards still paired, and LoRA adapters refused as models.
- **Studio.** Extra launch arguments persist per model and profile (#74); a context-length number field above
  the slider (#53), with a native pack's trained length as its ceiling (#72); the prepare page no longer
  races engine switches, saves real offline variant file names, plans with the quick probe and shows proxy
  format hints (#76); the engine list does not reorder while an engine installs (#88), and progress ticks
  patch in place (#70).
- **Fixes.** The five #83 feedback bugs; the grey stuck window from an interrupted dialog close (#78); and
  hardware detection that takes the real card instead of a virtual display adapter (#60).
- **Update.** A top-right update badge with the new version's notes and the update buttons (#79).

### 0.1.6 — [release notes](release-notes-0.1.6.md)

No model is bound to an engine any more, and the 0.1.5 feedback is finished.

- **Model and engine freedom (#107).** Any `.basalt` pack is planned, prepared and started, and an
  unverified third-party pack is named by its file, size and recorded digest; the engine list keeps every
  seat with `engine_choice_unlisted` instead of hiding an engine whose documentation does not list the
  model's family; the Hub imports unpublished packs; download integrity checks are unchanged. Still
  refused: a pack given to an engine that cannot read its format, a missing PLE table or tokenizer, a card
  Basalt has no build for, and a download hash mismatch.
- **Basalt on 16 GB cards (#108).** No `--resident-budget-gib` is guessed any more: the engine sizes its
  resident set, and a failed start shows the engine's own `error:` line and its run folder instead of an
  HTTP 503.
- **Vision and projectors (#106, #111).** Cards say "projector available" or "no projector file" and no
  projector path is `null`; one naming rule covers the spellings the ecosystem publishes.
- **Feedback from 0.1.5 finished (#104 item 4, the rest of #104, #84).** Dialogs whose visibility rode on
  an animation cannot go grey again; the search takes Chinese through an input method; image recognition
  no longer reads `null`; thinking can be turned off per request (OpenAI and Anthropic fields — llama.cpp
  honours it, the specialist engines decide at launch); downloaded rows name the model before the
  quantisation.
- **Linux (#87).** One entry per GPU by PCI bus id or UUID, Linux-readable notes that read the same on
  Linux, and the `plinth` command found inside the AppImage.
- **Native Strata packs (#75, #94).** PLE table and tokenizer resolve from the package root, Vision and MTP
  companions are not models, missing companions are coded errors that name the folder to fill, and the
  prepare page opens the model folder.
- **Engine start-up test (#55).** Progress while a found build's test runs, and a test that keeps a
  successful automatic update from logging a failed attempt.

### 0.1.7 — [release notes](release-notes-0.1.7.md)

Every card the engine can use, a model library you can choose and move, downloads that outlive a reload,
models switched by a request, and LAN access without a key.

- **Multi-GPU (#142, #155).** Automatic uses every card that suits the build, every figure a launch depends on is
  the selected set's total, and the Strata GGUF route's `--layer-split auto` (or `--split-device`, or
  `--tensor-split`) is read from the build's own `--help` — and, when the help hides the flag as Strata
  0.1.77's does, from a side-effect-free probe the build itself answers (`--serve --layer-split bogus`, no model,
  no server); a build that answers no or cannot be asked is started on one card with a note, and nothing is
  refused. The native `.strata` route still says plainly that it takes one card. `--devices auto|cpu|N[,N]` and
  the Parameters screen expose the choice.
- **PolyStrata drafting (#135, #140).** Automatic is the default again: nothing turns the engine's drafting
  off, the model's own MTP (`blk.40`) is used when the file carries it, and only an explicit off writes
  `--no-draft`.
- **Engine folders you already have (#124).** A folder that looks like an engine but is not usable is
  listed with its reason instead of vanishing; the installer's `terminal/current` bundle is found; an
  official Basalt folder imports without Python, the converter or the runtime.
- **Storage, downloads, library boot (#125, #130, #137).** Settings > Storage chooses, adds and moves the
  model library with path-only or move, checked copies and rollback, and gates on running tasks,
  unfinished downloads and models that use files outside the library; a running download survives a reload
  and gets a top-bar entry; the library opens before its folders are walked.
- **ModelScope (#80, second stage).** A real download source behind a setting, Hugging Face still the
  default and the plan's authority, tokens kept apart, size and SHA-256 unchanged.
- **Chat and API (#131, #240, #121, #122).** Pictures and text/code files in the composer behind a
  vision gate, OpenAI and Anthropic shapes built once in the engines crate; a `/v1` request that names
  another model switches to it (stop, then load, 409 while busy, one switch at a time); the two remote keys
  are named in the app and in the 401.
- **LAN and `/admin` (#134).** One LAN switch, no key by default when it is on, private addresses only
  with public sources refused, `Host`/`Origin` checks either way, and the gateway's own management page.
- **Linux update (#133).** The AppImage replaces itself atomically from a verified `latest.json` entry and
  keeps `<name>.old`; a `.deb` is downloaded and the `apt install` command is offered. No elevation.
- **Planning (#141).** `network-audit-china-no-vpn.md` audits the four network journeys for a person in
  mainland China without a VPN or system proxy. It changed no product code; it is the base for 0.1.8.

### 0.1.8 — [release notes](release-notes-0.1.8.md)

A shell that is the objects you manage, engine cards that stay quiet until asked, a model family you choose
a file from and can switch while it runs, updates and engine files a mirror may carry but cannot change,
ModelScope as a full model source, and one screen that checks every network source you use.

- **The object-first shell (#196, #204).** The rail lists the objects — workspace, models, engines, chat,
  monitor — with settings and help pinned at the bottom; engines are their own page, prepare is contextual
  (`#/prepare`, custom configuration at `#/prepare/config`), and every old address (`#/tuning`, `#/assets`,
  `#/logs`, `#/feedback`, `#/monitor/hist`, the old Studio tabs) lands on its new home without a new
  history entry.
- **Engine cards (#166).** One card per engine (name, state, a one-line summary, its own install button with
  a one-line plan), the full note and package list behind **Details**, and a segmented control that moves
  only its pill.
- **Model families (#163, #170, #171).** A folder with a model, split shards, companions, a projector, a PLE
  table or an MTP draft is one candidate whose files carry roles; a row with several model files opens a
  picker and remembers the choice; switching while the model runs stops and loads under one gate
  (`already_loading` while busy); "use" on the loaded file opens the Studio instead of reloading; MTP is
  Auto or Off for llama.cpp too.
- **Signed updates (#205, #161, #162).** A minisign signature over the exact `latest.json` bytes, ordered
  update sources with fallback, a bad signature stopping the walk, downgrade/replay/stale gates, Linux
  verifying the signed SHA-256 and size, Pages as metadata only, and update notes rendered as a small
  Markdown subset (escaped first). This build is in the migration window (`PLINTH_UPDATE_MANIFEST_KEYS`
  empty): the unsigned manifest is accepted and the card says so.
- **Engines through mirrors, and a signed engine list (#214).** Every engine file is fetched through the
  mirrors before the official address, and `engine-manifest.json` is a signature-first source of verified
  versions and checksums (rotation, replay and expiry checked; a contradiction is a conflict). It is signed with
  the release key `A7C4E2D19B6F3058` and published under the `engine-manifest` release tag (sequence 1: 31 files
  of llama.cpp, Strata, PolyStrata and Basalt); the repository's fixtures use their own test key.
- **ModelScope (#215).** Search, repository detail and files, shards/companions/quantisation on its layout,
  `modelscope:`/`modelrepo:`/page addresses, and Hugging Face as identity authority while it answers — a
  ModelScope file serves bytes only when path, size and SHA-256 agree, otherwise the plan falls back with a
  reason.
- **The network check (#221).** Settings › Network's **Network check** card probes every source (Hugging Face,
  ModelScope, `api.github.com`, `github.com`, the mirrors, both update manifests), suggests an order that
  only a click applies, records whether the order is default/detected/manual, and offers the manual paths
  when nothing answers; first start runs it quietly.
- **Managed `/admin` (#206, #207).** Session sign-in (HttpOnly cookie, CSRF token, idle expiry, login rate
  limit) on top of the existing Host/Origin checks, a dashboard, model load/switch/stop, settings with
  write-only secrets and the LAN access controls, engine check/update/rollback, and an audit table of
  gateway actions.
- **Fixes.** A failed start no longer locks the interface (#144); a Basalt folder keeps its CUDA DLLs and
  Strata's desktop install is listed (#124); a model without a per-layer table is no longer refused (#165);
  Windows application control is its own error with correct copy (#172, #173, #175); the PolyStrata bench
  and the installed-llama.cpp status (#180); the management API and auto-load take every prepared engine
  (#181); one Plinth per data folder on Windows (#182); the no-thinking switch reaches a start and survives
  a save (#194, #211); `plinth hw` asks storage first and `plinth net` names the desktop program (#208);
  PolyStrata `nvfp4` KV and a fit that follows the format, **not run on real hardware** (#216).
- **Not in this build.** Linux single instance (item 292), a real signed manifest key and a published engine
  list, a real blocked-network run of the network check, real-hardware `nvfp4`, the MXFP8 Basalt catalog,
  and macOS.

### 0.1.9 — [release notes](release-notes-0.1.9.md)

Each model keeps its own launch settings, a guide leads to the first reply, and two llama.cpp instances can run behind
one gateway (preview). The instance called `default` keeps the 0.1.7 behaviour, so a request or page written for 0.1.7
still means the same thing.

- **Launch settings per model.** Models > Parameters searches, edits and saves settings in one `.launch.json` file per
  model, with a preview of the command ([guide](params-file-0.1.9.md)).
- **First-reply guide**, which can also be replayed for one page.
- **Instances page.** Definitions are created with `plinth instance create`; the page starts, stops and restarts them and
  shows their logs. `plinth serve --instances` puts them behind one address.
- **Engine contract v1 (`plinth.engine/v1`).** `docs/engine-contract-v1.md` and
  `crates/plinth-engines/src/contract/`: the `Engine` trait, its values, and the manifest and version rules; a
  fake engine (`contract/fake.rs`) with its own helper process (`src/bin/plinth_fake_engine.rs`); and a contract
  suite (`tests/contract_v1.rs`) that runs on Windows and Linux in CI. The contract is passive: it never spawns or
  kills a process.
- **llama.cpp is the reference adapter.** `llama_cpp/bridge.rs` implements the contract over the 0.1.x adapter, and
  `manage.rs` builds every instance start on it; an instance of any other engine is refused with
  `engine_unavailable` in this release. Verified on 2 × RTX 4080 SUPER, one instance bound to each card: one chat
  on each, and stopping the first left the second answering (`tests/contract_llama.rs`, ignored in CI).
- **Per-library instance store.** One file per alias, `<library>/instances/<alias>.json`, `schema: 1`; the alias,
  the model reference (a `sha256`, not a path), the launch parameters, `auto_load`, `keep_warm`, `restart` and
  `queue`. The 0.1.x settings, `autoload.json` and the model's `plinth.model.json` are read once to write
  `default.json`, after a backup copy of the files it read; a corrupt file disables that one alias and nothing else.
- **Per-instance runner.** Owns one alias end to end: the port reservation, the child in its own Windows Job Object
  (kill-on-close) or Linux process group, its stdin kept open as a pipe, the log file and run folder, and the
  model's locks until the whole tree is gone. It publishes `starting → running` only in order — the engine's health
  answer, then port ownership read from the kernel (`GetExtendedTcpTable`, `/proc/net/tcp*`), then the warm-up the
  engine declares. A start that cannot publish takes the tree down, releases the port and keeps the engine's own
  words. A crash restarts the **same** launch with backoff, attempts capped, and never with changed parameters.
- **Instance registry and multi-backend gateway.** One runner per alias and one routing map; routing by the request's
  `model` and by the `/i/<alias>/` path, `/v1/models` lists every ID, and one execution slot with four waiters per
  instance (a fifth is `429 instance_busy` with `Retry-After`). The access log records the row that routed the
  request (`id`, `default`, `compat`, `path`).
- **`plinth instance`, management routes and model identity.** `plinth instance
  list|show|create|remove|start|stop|restart|logs|migrate`, the §4.6 routes under `/plinth/v1/instances`, and a
  start that hands the engine the file the record hashes: a file whose content is not the recorded `sha256` is
  `instance_model_mismatch` before any child exists.
  Auto-load is a field of each instance, the 0.1.7 routes (`/plinth/v1/models/load`, `/plinth/v1/stop`) drive
  `default` and nothing else, and a second gateway on one library is refused with `gateway_locked`.
- **CUDA architecture warning for manually imported builds.** A build's compiler targets are read from the build's own
  metadata (`BUILD.json` / `engine-component.json` `archs`) or, for llama.cpp, from the nvcc record and PTX `.target` in the
  fatbin sections of its `ggml-cuda.dll` / `libggml-cuda.so`; the answer is kept in the build's capability record. A start on a
  card the build has no kernels for says so before it starts, naming both sides, and still starts it when asked — the engine's
  own error stays the final word. A build that states nothing says nothing.
- **Limits of this version.** Two llama.cpp instances; desktop chat used the Workbench model only.

### 0.1.10 — [release notes](release-notes-0.1.10.md)

A download manager, checks before a start, chat from a phone, and finer control of the four engines.

- **Downloads.** Pause, resume and retry across restarts with a history per library; peak disk space by drive before a
  download; optional automatic choice between Hugging Face, ModelScope and mirrors after path, size and SHA-256 agree.
- **Starting a model.** Possible problems are listed before the start, a failed start suggests a next step, and the last
  settings that worked can be tried once. A memory estimate alone does not block a start.
- **Chat.** `/chat` on the LAN for a phone, and older messages can be summarized when the context runs out.
- **Engines.** Ten llama.cpp KV cache formats and YaRN; Strata memory reserves, expert mapping and image reader; PolyStrata
  0.1.9 installs update in place; Basalt vision, `nvfp4` cache, `max-running` and MTP choices, and an engine folder can be
  compared with the official release.
- **Gateway.** The management key is separate from the access key.

### 0.1.11 to 0.1.26 — small fixes

| Version | What changed |
| --- | --- |
| [0.1.11](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.11) | Importing a folder that is already inside the model library explains what to do next (#301). |
| [0.1.12](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.12) | The desktop opens without waiting for engine discovery or log history. |
| [0.1.13](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.13) | Model search tries more results when an earlier candidate cannot be read. |
| [0.1.14](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.14) | Switching GGUF files honors the saved engine of the target file; choosing the running file again no longer restarts it. |
| [0.1.15](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.15) | Unlisted architectures and models without an estimate can be tried with a warning; explicit cache, context and reserve options win; an instance can follow the active engine build or pin one. |
| [0.1.16](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.16) | Engine settings name the missing hardware or driver requirement when no package fits. |
| [0.1.17](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.17) | A reused Strata archive is verified against the release that first published it. |
| [0.1.18](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.18) | A first llama.cpp install uses the configured proxy and gives each source one time-limited attempt. |
| [0.1.19](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.19) | The Radeon 8065S name is matched to the Strata HIP (RDNA 3) package on Windows; no physical card was tested. |
| [0.1.20](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.20) | A converted Strata GGUF starts with a 256-token prefill chunk when none is set. |
| [0.1.21](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.21) | The engine's own message is shown when Strata refuses to start for missing arguments. |
| [0.1.22](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.22) | The command line describes a gateway that answers but does not own the library; two upstream AMD archive names are recognized on Linux. |
| [0.1.23](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.23) | Typing extra engine arguments keeps focus and input-method text; clearer missing-shard and PLE messages (#336, #339). |
| [0.1.24](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.24) | Draft companions are told apart from full MTP models by GGUF structure; a changed launch engine asks before it is saved (#340, #341, #349). |
| [0.1.25](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.25) | PolyStrata diagnostics show real sizes and free space; a missing Strata conversion helper is named (#352, #330). |
| [0.1.26](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.26) | Settings saved from two Plinth processes no longer overwrite each other; client reasoning settings are kept; better llama.cpp placement estimates (#358, #321, #320). |

### 0.1.27 — [release notes](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.27)

- **Models.** The first start shows where models are stored and lets you choose; search loads more results; LoRA adapters
  and split files beside a model no longer block its import; profiles follow the model the library lists (#324, #337, #335,
  #318).
- **Preparing and engines.** The Strata PLE table is checked against the model; the Basalt Python environment is verified
  before switching; an engine install retries when Windows still holds a file (#346, #356, #367, #366, #372).
- **Windows.** Hardware discovery at start skips mapped network drives (#298).

### 0.1.28 — [release notes](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.28)

- Importing a Strata build whose package shape conflicts with an installed one is refused before anything is written, and
  `plinth engine import` finishes the rest of a batch and reports what failed (#371).

### 0.1.29 — [release notes](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.29)

- **Basalt.** Inputs and the Python environment are checked before the running instance is stopped (#379).
- **Linux.** Strata AMD HIP packages for RDNA 2, 3, 4 and Strix Halo, and engine folders can be imported; not verified on a
  physical AMD machine (#350).
- **Engine records.** Unified Strata `q4_lite` packages are recognized, and an interrupted change to a build's records is
  completed or rolled back (#378, #383, #387).
- **Desktop.** Download buttons stay in place while progress updates, and saved device choices display as saved (#385, #388).

### 0.2.0 Nexus — [release notes](https://github.com/Scorp1o117/plinth/releases/tag/v0.2.0)

- **Basalt and Strata join the instance registry.** An approved launch is bound to the model, the build and the choices that
  were approved, and is rechecked before it starts (#420, #532, #427, #528).
- **Strata packages** are installed as a verified engine and Control pair (#526, #529, #530).
- **Several instances from the command line.** Requests are routed by the `model` field, and a failure names the instance it
  belongs to (#527, #531).
- **External inference services** can be registered. They are entries only: Plinth does not contact them (#533).
- **Chat with your own API key**, with a native confirmation before every message (#441).
- Not run on real hardware for this release: Basalt and Strata starts and conversions, and routing between several instances.

### 0.2.1 — [release notes](https://github.com/Scorp1o117/plinth/releases/tag/v0.2.1)

- **NInfer.** A build you already have runs `.ninfer` packs in place; Plinth does not download the engine (#437).
- **Engines page.** Installed builds are listed with the exact active and previous one (#546 and others).
- **Import and preview guidance** for split GGUFs, mixed folders and files placed by hand (#538 and others).
- **Own API key.** Uncertain outcomes are stated as uncertain, and nothing is resent automatically (#535, #595 and others).
- **First built-in MCP tool**, which lists models, asks before each call (#534).
- Inkling 2 Strata packs are recognized in an isolated preview; that is not support for running them (#605).

### 0.2.2 — [release notes](https://github.com/Scorp1o117/plinth/releases/tag/v0.2.2)

- **Import and prepare messages** say what was checked and no longer guess from file names (#608, #610, #612, #622 and others).
- **Prepare** offers a manual replan after a failed plan (#632).
- **Basalt** builds that declare single-file format 2 can reuse packs already converted to it (#552).
- **Strata updates** match the unified Windows HIP `q4_lite` packages (#554).
- **Own API key.** The text warns that a manual resend may send a message twice (#614).

## Planned

No dates and no version numbers. These three are announced on the website as coming soon:

- **Speech to text.**
- **Text to speech.**
- **Image generation.**

For speech, the gateway routes and a local audio workbench are already in the code (#405), but the installer brings no audio
host or model, so it is not a finished feature.

## Backlog (deferred; must not be forgotten)

- **Basalt capability probing instead of version comparison** (Claude酱 item 189). Today Plinth decides
  which down-expert pairs a Basalt build can read from the version (`requant::TABLE_V07`), and assumes the
  table for later v0.7 builds. The goal is to ask the build itself — the way Strata capability probing
  replaced version checks in #33/#37 — and refuse only what it really cannot read. **Wait until the Basalt
  format is stable**; the table is still the safer answer while packs are tied to the build that made them.
  Since 0.2.2 a build is asked which single-file pack formats it reads (#552); the pair table still goes by version.
- **Pair table for later Basalt builds** (release-readiness, RC5.4): the v0.7.0/v0.7.1 pair table is reused
  for any later v0.7 build. Re-read it (or replace it with the capability probe above) when a new Basalt
  build ships.
- **Download speed limit** is not supported yet (0.1.0 known limits); Settings says so.
- **Remote-access firewall elevation** was verified only up to the UAC confirmation dialog.
- **Platform coverage**: AMD (HIP), Intel Arc (SYCL) and Pascal (CUDA 12) engine packs are verified for
  download, checksum and unpack only, not run on the matching cards; PolyStrata has no desktop run at its
  real free-RAM floor; llama.cpp's Vulkan build was never run; the English installer pages were checked on
  a forced-English build, not on an English Windows.
- **Basalt temperature-0 determinism**: whether the same settings give the same answer with the MTP draft
  model on and off could not be shown on the test PC (the engine differs between fresh starts on its own).
- **External download managers** (#80). ModelScope, mirrors and an automatic choice of source have shipped (0.1.7, 0.1.8,
  0.1.10). Thunder/迅雷 remains unimplemented pending a compliance review: no integration, and no link is handed to an
  external download manager.
- **0.1.5 release acceptance checks** (carried over from the 0.1.5 checklist; record the result here when run): the
  installer proof on an empty profile, an in-place 0.1.2 → 0.1.5 upgrade keeping models and settings, and Linux x86_64 on
  real hardware (install, engine start, one real inference — CI proves the build and the unit tests only). The window proof
  at 125% and 175% display scaling is done (build `080c776`, 17/17 checks at each scaling).
- **Left from the 0.2.0 scope as it was written before that release** (not rechecked against 0.2.2): scheduling for more than
  two instances by what the machine can hold, the engine contract for PolyStrata, and memory and card use shown per
  instance without enforcing it. Real-time voice conversation was never in that scope.
- **China no-VPN audit** (#141): mirrors, full ModelScope support and the network check came out of it in 0.1.8; a run on a
  really blocked network is not recorded.

## Known limitations

- **Downgrades are only refused from 0.1.2 on.** The 0.1.0 and 0.1.1 setups still replace a newer
  installation, because the refusal lives in the setup itself and an old package cannot be changed
  retroactively. 0.1.2 and later refuse and change nothing. The fix cannot be backported to shipped
  installers.
- **Release notes are bilingual.** The notes of a version carry an English section and a
  Chinese section with the same facts (download, SHA-256, what changed, verified, not verified/known
  limits). A fact added to one language goes into the other in the same change; the site's download card
  points at the same installer.
- 0.1.0–0.1.2 were Windows x64 only; 0.1.5 adds Linux (deb + AppImage, x86_64). No macOS build yet. The installer is not
  Authenticode-signed, so SmartScreen warns on first run; the update signature is separate and is in place.
- Verification is one PC (RTX 5070 Ti 16 GB, 32 GB RAM) and a small set of model files. The interface marks
  estimates as estimates.
