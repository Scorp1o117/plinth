# Plinth 0.1.10 — release notes

[English](#english) · [中文](#中文)

> Notes for the 0.1.10 code tree: the four-engine 0.1.10 combination with the explicit-context,
> Prepare-row, conversation-cache and estimate corrections described below. This document is part of that
> source tree. It does not name release assets, checksums or download links, and it
> makes no availability claim; those are filled in at release time. The version files still say `0.1.9`, so it
> describes the 0.1.10 source, not a published build. Everything below is written from what that source does and from
> records that are in it; nothing here promises a speed or a memory figure measured on a real card, and nothing
> here promises that a context longer than the length the model states will run.

---

## English

### What this version is

0.1.10 is the next step after 0.1.9, and it is mostly about the moments around a start: what Plinth checks
first, what it remembers from the last start that worked, what it does with a download that was interrupted, and
what it says when an engine or a file refuses. It also rounds out the parameter pages of all four engines: each
control now says what it knows, and the arguments you type are the ones that run. It also stops Plinth from quietly
cutting a context length you set down to the one the model states, and it makes the Prepare page start the file it
just downloaded. The shape of 0.1.9 stays: one
desktop workspace with one model at a time, and the two-instance definitions and their gateway keep their 0.1.9
shape. It installs over 0.1.9 in place; no model has to be imported or converted again because of this version.

### A start that explains itself

- **Before Start, a short notice names the next step.** It is built from the gateway that owns the port, the
  installed build records and the hardware facts. It can say that the local API is offline, that no usable engine
  build was found, that a runtime file is missing, that the engine does not support this card or model, that a port
  is taken, or that memory may be tight. The checks are advice: only the actual launch and the engine can refuse,
  and a tight memory estimate still lets you start. After a failed start, the same notice names the first action to
  try — logs, launch parameters, another engine or Prepare — and keeps the technical detail behind a redacted
  fold.

- **The last working launch can be borrowed once.** From a downloaded model's detail, **Last working settings**
  previews the launch values recorded the last time this model file reached ready with this engine in this
  library: context, GPU layers, CPU experts, cache type, Flash Attention, batch, threads, requests at once and
  reserved VRAM. It compares them with the current values and applies only after an explicit click, once, to the
  next matching start. Saved settings and the running model do not change. The change can be undone before that
  start, and quitting Plinth clears it. Extra launch arguments that may override the values are called out, not
  hidden. There is one record per library, model file and engine; a new successful start replaces it, and a
  damaged record is reported rather than used.

- **A model that is already running is not started twice by accident.** Saving a parameter set for the running
  model writes the file and says that the engine keeps what it started with; the page sends you to the Studio to
  stop it and start it again there, because that is where the saved file is read. Starting one model over another
  that is running is refused with a sentence that names the model and its port.

### Downloads you can see through

- **Space is read where the folder is.** The preparation plan reads free space at the library folder, or at its
  nearest existing parent, not from the first letter of a path or a root volume. It shows, per drive, the peak
  additional space, the free space, the bytes it can reuse or resume, the temporary files, cache copies and model
  copies it expects, and what it keeps free for downloads. The figures are estimates: a definite shortage stops the
  plan with the drive and the numbers, while an estimate that only exceeds free space is a warning you can continue
  past. Unknown free space or unknown file sizes stay unknown — no zero, no invented figure — and **Check again**
  re-reads them. Hard links share space; copies across drives need extra space, so keep cache, temporary files and
  models on one drive.

- **A download survives a look away.** Pause and resume keep the bytes already written. Cancelling keeps the ranges
  that can be resumed, and Retry prepares the same file again and reuses the partial file. History is kept per model
  library, not in one global list: after a refresh or a restart, ongoing tasks are reconciled, an interrupted one
  becomes an interrupted row, and a completed, failed or cancelled task can be retried or shown in its folder. The
  page shows up to 200 records from the last 30 days and can show more. Clearing history deletes records, not
  files. A row opens a model only in the library that owns it; from another library, or when the record cannot be
  matched, it says so instead of opening a different model. A history file that cannot be read is copied aside
  before the complete rows are kept and rewritten.

- **Automatic source choice is opt-in.** With **Choose a download source automatically** on, Plinth may compare
  Hugging Face and ModelScope when both are allowed, or two mirrors of the same registry. Only files that are the
  same file qualify: same path, same size and the same SHA-256, each side resolved at its own commit. The comparison
  reads a small sample for at most two seconds, needs at least 64 MiB left, and never writes sample bytes into the
  partial file or changes the order when there is no clear gain. A sustained slow transfer may switch once to the
  verified backup, and the next file keeps that peer. A specific source, a saved token or a manual order skips the
  comparison. The page names which source ran, so a fallback is not silent.

- **Import says what it did with the files.** Before an import, the page says that Plinth links or reuses the files
  it can and uses the original in place when it cannot. After the import it reports how much was hard-linked or
  reused, how much is used in place, and which source folder must stay where it is; when placement is unknown it
  keeps the warning. A refreshed entry is reported as refreshed, not added again.

- **Two downloads to one place are told apart.** A second version that would write to the same location while the
  first is still downloading says so and asks you to retry, instead of sharing the folder.

### Chat on the LAN, and long conversations

- **The gateway serves a browser chat page.** Settings shows the `/chat` address beside the API address. The page
  signs in with the LAN access key and keeps a short-lived, same-origin session separate from the management
  session. A wrong key or a login that is too large is refused before the request body is accepted. Stopping an
  answer keeps the original question and the draft; Retry sends the original question, not the draft, and a stream
  failure leaves both. A management-key rotation does not end a chat; an access-key rotation does.

- **The API address is only shown while it serves.** The address is published after the gateway binds, is dropped
  when a start fails or the listener closes, and a port held by another program is described as that, never offered
  as this app's address. The copy button follows the same rule, so an address that is not listening cannot be
  copied.

- **Long chats can be summarized.** **Summarize earlier messages and continue** replaces the older part with a
  summary while keeping the last complete exchange and the draft. It shows progress, can be stopped, and a failed or
  cancelled summary leaves the chat unchanged. It reserves room for the summary, the recent turn, the draft and a
  reply, and stops after a bounded number of passes. Compaction is offered only when the context limit is known; a
  chat with pending attachments is excluded, and the guards cannot promise an exact tokenizer fit.

- **The composer stays usable on a phone.** The page follows the height that can actually be seen rather than the
  screen: in a phone's landscape, with a browser toolbar or a keyboard open, the input and Send keep their size and
  stay inside the visible area, and the conversation and the draft survive the rotation. The geometry is checked at
  phone-sized viewports in a browser and the served page has its own test; a pass with a second physical device on a
  real LAN is still outstanding.

- **Your own management key.** Settings and the admin page can set, copy and replace the management key. It must be
  20 to 128 printable ASCII characters without spaces and different from the access key. Replacing it stops the old
  key immediately and ends admin sessions, so sign in again with the new one; a failed save rolls back to the old
  key. The wrong-key limits are unchanged, but a signed-in admin page's own polling no longer counts as wrong keys,
  and a page opened before sign-in no longer sends management reads, so several open tabs cannot lock the address.

- **A read-only admin panel under the loopback exemption.** When that opt-in is on, the gateway's `/admin` page can
  show status, network, models and audit before a sign-in; every write still needs a sign-in, and a sign-in in
  another tab makes the page changeable. Signing out returns the read-only panel. No authentication, origin, CSRF or
  write rule is relaxed.

### Models, revisions and files

- **Only a commit is a revision.** A download pinned to a revision resolves the revision the row names; a file that
  revision does not hold is refused instead of being answered with a sibling file from another revision. A pin
  still wins over every other rule.

- **A folder is not a revision.** The command line writes a branch name as a folder, so a library can hold `main`
  and `v2` with the same file name. A click on such a revisionless row that is not `main` is now refused with a
  sentence that writes nothing, instead of saving one folder's settings while the next start read another. A
  selection that genuinely names no revision keeps the old `main`-first default, and a fixed commit keeps its exact
  revision through the page, the save, the reopen and the start.

- **The file you clicked is the file that starts.** A file name the library does not hold is refused instead of
  being answered by another file of the same folder; a start that names a repository is answered only from that
  repository's own import, never from another repository's folder that happens to hold the same file name; and a
  multi-quantisation picker saves the file you chose, not the card's recommendation. A selection whose library row
  is gone is refused — no other folder, no `main`, no download.

- **The Prepare page starts the file it just downloaded.** When a plan's revision is a folder name and not a commit
  — a ModelScope ref, a branch folder the command line wrote, an import's own folder — the Prepare page's own start
  used to fall back to the old lookup, so it could start `main`, or whichever folder came first, while the page said
  the folder this run had just written. Both of the page's start paths now carry the library row's own file id, the
  native and other-engine route looks the plan's folder up by its own identity, and a pinned commit still goes
  through the pinned lookup. A file the library does not list keeps the old lookup; the helper never invents another
  file.

- **The engine is the target's, not the previous selection's.** Opening a model's launch parameters from its
  library row takes that model's own engine: its saved launch file first, then a native pack's engine, then the
  engine an instance already serves, then the same order a model pick uses. A GGUF never gets an engine from its
  file extension, and an existing selection is opened without rewriting anything.

### Engines: updates, official folders, and a PolyStrata install from 0.1.9

- **An engine update chooses a build that fits this PC.** Settings → Engine updates checks all four engines. It
  names the package for this platform and backend; if the newest release has no complete package for this PC, it
  says so instead of installing a fragment. The checksum must come from a source Plinth can trust — pinned in the
  app, in its signed engine list, or published by GitHub for the release; a mirror-only or missing checksum is not
  installed. An older or incomparable version is not installed either. After download and unpack, the new build runs
  a start-up test; if it fails, the old build stays in use. A running model is stopped and started on the new build,
  and put back on the old one if it cannot start there. The old build is kept either way, and **Go back** returns to
  it; going back stops the running model and does not start it again by itself. A converted file that would stop
  working under the new build is named before the switch, with the reason; Plinth never starts a conversion by
  itself.

- **A PolyStrata install from 0.1.9 is updated in place.** A 0.1.9 library keeps its PolyStrata control component
  under the folder name Plinth used then, and the control tree a start reads (`terminal`, which holds
  `serve/server.py`) sits inside it. The update now proves that tree and records it in the new build, instead of the
  broader component folder beside it, which carries no `serve/server.py` for a start to read. A folder that cannot
  be proven stops the update before a build is written, and the old build and its folder stay exactly as they are;
  nothing is moved, renamed, copied or deleted.

- **An unverified Basalt folder can be checked against an official release.** The Engines page lists a Basalt
  release folder that Plinth has never installed, but does not start or import it. **Check against an official
  release** asks for the release tag, and optionally an official package already on this PC. Plinth looks up the
  release and its checksum online; after you confirm exactly what it showed, it compares every file of the folder
  with the official package — files have to match in size and SHA-256, and the folder must hold nothing the package
  does not. A file you added yourself refuses the whole folder, and Plinth does not delete it. The check can be
  stopped until the import starts; a change on either side asks for confirmation again. Only a verified folder is
  imported, and it then becomes a build like any other. Each copy of the folder needs its own check; no trust source
  is added or relaxed.

### Parameters that say what they know

- **Context length is what the model states.** The editor shows the length the model itself declares and where it
  came from — the GGUF header, the Hub configuration, the model's own metadata or a native pack's header — and a
  model that states no length stays unknown: Plinth guesses none and says that only the launch file's own limit is
  left. A typed length is exact; a number field is a draft that commits once when you leave it, not on every
  keystroke, and an open conflict stays open with both values instead of silently stopping. A number you set — in the
  page, a launch profile or the model's own launch file — is the number the launch asks for: it is no longer rewritten
  down to the length the model states. The notes then say the stated length, Plinth adds no rope scaling of its own,
  and the engine decides whether it runs at that length. A preset nobody chose is still capped at the stated length,
  and a file that states no length is not given a ceiling. The command preview is the command a start builds, and it
  adds the graphics-card numbers Plinth probed and the model's own side files.

- **Basalt's page opens on the context a start writes.** Its default is the adapter's own value for the preset
  (2048 for Balanced, 1024 for Low video memory) instead of the card's recommendation, and a note names this card's
  recommendation as a suggestion: a save that did not set a length writes no context, so a recommendation never
  becomes a setting. **Requests at once** is Basalt's own `max-running` of that one instance and is written only
  when you set it; the note says it is concurrent requests, not more model instances, and Plinth guesses neither a
  number nor a video-memory figure from it. The MTP drafter is a choice per model file: automatic keeps the build
  whose converter interface was checked, off never makes one, and on asks for one on the builds that were checked
  and refuses any other build before conversion; a converter that does not show the interface it needs stops the run
  before anything is converted. A native `.basalt` pack is used as it is, and the setting changes only a GGUF
  conversion.

- **llama.cpp offers ten conversation-memory words, and your own arguments are the ones that run.** The cache
  control offers the ten words this build takes, with the engine's own block sizes in the estimate; they stay
  llama.cpp's, and each other engine keeps its own list. An inference argument you type — context, batch, threads,
  Flash Attention, cache type, GPU layers, experts in RAM, draft layers, speculative types, devices, projector
  placement — is the value that runs: Plinth removes its own copy of that option and appends yours, so the preview,
  the plan and the estimate agree. A cache word Plinth cannot size is still passed, and the estimate is marked
  unknown with the reason instead of inventing a figure. A cache word saved for another engine is kept rather than
  replaced: the page says which word it is, which engine does not take it and which words that engine does take,
  and a start that carries it is refused with the same reason. What stays a boundary and is refused in every spelling is
  the model file and its source, the address and port, the alias, the embedding mode, the PLE tensor, the projector
  and draft files, the engine's own UI, `/slots`, `/metrics`, auth/TLS/CORS, and the multi-model router.

- **YaRN is on demand.** Only llama.cpp offers **Extend the context (YaRN)**. When you type a target longer than the
  length the model states, Plinth writes llama.cpp's rope flags once, from that stated length, and the launch is asked
  for exactly the target you typed; clearing the field goes back to the model's own length. Plinth does not promise
  that the engine starts at that length: the engine's own answer is what you get, and quality past the stated length
  is not measured. It refuses to write a second scaling on a model that already scales positions, refuses to guess a
  factor for a model that states no length, and refuses a target that is not longer. Your own rope arguments in the
  extra arguments win, and Plinth writes none of its own. Memory grows with the longer context.

- **Basalt cache precision is a real choice.** Basalt offers nvfp4 beside its unchanged fp16 default and passes the
  chosen word as the `kv` key of the model entry in the config Plinth generates. The notes say what is known: Basalt
  documents nvfp4 for one card, it has no batch attention kernels for nvfp4, and speed, memory and answer quality
  are not measured. nvfp4 together with kv-resident is refused by the engine, so Plinth writes fp16 for that pair. A
  running Basalt does not report the precision over HTTP; its own log is what confirms it.

- **Strata's GGUF route now shows the launch options it can take, and a value nobody set writes no flag.** Reserved
  video memory, RAM kept free, the conversation cache, prefill, pool workers and the cards are editable, and an
  empty field leaves the engine's own policy in charge: the control's Windows rule for RAM, the engine's own
  automatic sizing for the conversation cache, its own default for prefill and its own video-memory margin. A
  number you set is written once and is the one the context and the estimate use, so the plan and the launch do not
  disagree. PolyStrata keeps its older defaults, takes no `--device` argument, and binds the cards you choose with
  the runtime's visibility variable while the engine spreads the model over them.

- **The experts switch is the memory trade in one line.** Strata's GGUF route has always passed `--mmap-experts`:
  the expert weights are mapped from the model files and read through the system file cache as needed. Parameters
  now offers that switch with three answers — Plinth's default (on), on, and off. Off leaves the flag out, and the
  engine then loads every expert into RAM: the memory it needs grows by the size of those expert weights instead of
  being left to the file cache, and Plinth writes no figure for that growth. A switch of your own in the extra
  arguments is the one that runs, and the plan says so instead of quietly splitting the answer. Off is the same
  start as no flag at all, on purpose.

- **The picture reader's device and its image budget are yours.** Strata's GGUF route hands pictures to a separate
  reader program. Parameters chooses where that reader runs — Plinth's default CPU reader, which takes no video
  memory, or the card, which uses the reader's own video memory that the estimate above does not count — and the
  most image tokens one picture may become: empty is Plinth's 300, the number every earlier start wrote, and `0` is
  the engine's own "no limit", passed as itself. Both are per picture, never the conversation's length and never a
  video-memory figure. No card number is written: the engine falls back to the CPU reader by itself if the GPU
  reader cannot start, keeping the image limit. A native Basalt pack reads pictures inside the engine from its own
  section table, so neither field is offered there, and PolyStrata keeps the CPU section it has.

- **Vision follows the pack and the running engine.** A native Basalt pack is read from its own section table —
  tower, no tower or unknown — instead of its file extension. Automatic and Off are kept apart; a start writes the
  vision request only when the pack has the tower and the choice is Automatic. A projector the repository publishes
  at its revision root, outside the quantisation folder, is found too: automatic looks in the model's own folder
  first and at that shared file next, with f16, then bf16, then q8_0 preferred. A projector you name yourself can
  be any file in the library, and a saved choice reaches a start from the command line as well as from the app. The
  engine of a run is asked what it can read, and the chat refuses pictures for a text-only engine; a refused picture
  turn stays on screen, its words come back to the composer, and the next plain text turn goes out normally. A
  saved vision choice belongs to the next start, never to the run that is happening now.

### Interface

- One motion system covers navigation, tabs, dialogs, lists and the first-run guide rail, and it honors the
  system's reduced-motion setting. The guide rail claims only the steps this session actually walked, so a resumed,
  cancelled or failed run earns nothing it did not walk, and a guide can be resumed from Help. The monitor's
  context figure and speed belong to the running engine, with context shown per request, and a model that reports no
  speed says so instead of showing a number.

### Upgrade and compatibility

- **Windows.** The per-user installer replaces 0.1.9 in place and still needs no administrator rights. Settings,
  models, engine builds, the model library, instance definitions and per-model launch files stay where they are. The
  new files are the last-good launch record and the per-library download history; this version does not rewrite a
  model, convert one or import one again. The 0.1.9 instance data, including `default.json` and its definitions,
  keeps working, and a 0.1.9 library's PolyStrata control component is recognised where it is.

- **Linux.** The same `.deb` and AppImage, built on Ubuntu 24.04 with glibc 2.39. Ubuntu 24.04 or newer and Debian
  13 or newer are supported; Debian 12 and older cannot run this build. There is still no macOS build. The Linux
  packages are unsigned; the app checks the signed update manifest and the SHA-256 and byte size in it. An AppImage
  replaces itself after that check; a `.deb` offers the `apt install` command for you to run. Plinth never runs
  `sudo`.

- **Signing and warnings.** The Windows installer still carries no Authenticode signature, so SmartScreen may warn
  on first run; the SHA-256 on the release page is what to compare. The app's update manifest is separate from the
  installer and is verified with the key built into the app before any URL or checksum in it is used.

- **What the desktop still does not do.** It starts one workspace model at a time. The instance definitions and
  `plinth serve --instances` remain for API and CLI clients; only llama.cpp is served through the engine contract,
  while Strata, PolyStrata and Basalt start through their own paths. Two instances remain the supported shape;
  nothing schedules them against each other, the Instances page does not create or remove a definition, and the
  desktop's own chat still uses the workspace model.

### Known limitations and risks

- **The loopback exemption is unchanged and is still the first risk to read.** It is off by default, and the desktop
  has no switch for it. When it is turned on for a key-mode gateway, a local program may start, switch or stop the
  running model without the access key or an `/admin` sign-in; it does not add a way to edit model files, no other
  device gets it, and the unsigned `/admin` page still disables its write controls. This is the switch's
  pre-existing behaviour, kept deliberately, and it is not the no-key LAN mode. The command-line help of every
  command that takes the flag names what it lets a local program do, `plinth status` prints a warning while it is in
  effect, and the `/admin` page says the same. That is a warning, not a fix: enable it only when you trust every
  user and program on this PC.

- **LAN chat is plain HTTP on the local network.** Plinth does not encrypt the access key or the conversation; use it
  on a network you trust. A check with a second physical device on a real LAN has not been done for this version;
  the page, its permission boundary and its phone layout are covered on one machine. A manual summary keeps the last
  complete exchange and the draft and reserves space, but its guards cannot promise an exact tokenizer fit; an
  unknown context length disables it, and a chat with pending attachments is excluded.

- **An auto-load estimate is advice, not a gate.** A request that asks for a model that is not running shows the
  estimate in `models fit` and in the verdict card, and the start goes on to the engine, whose own answer is what
  you get. A model that needs preparation first, an unavailable engine and an unreadable VRAM figure still refuse.

- **Last working settings covers a short list.** Extra launch arguments can override the values, and the preview
  says so. There is one record per library, model file and engine; nothing is applied automatically, and the record
  is written only after a start reached ready.

- **Basalt cache precision has limits.** nvfp4 is passed on request and fp16 stays the default. The engine documents
  nvfp4 for one card, has no batch attention kernels for it, and Plinth makes no speed, memory or quality claim for
  it. nvfp4 with kv-resident is written as fp16 because the engine refuses the pair. A running Basalt does not
  report the precision it uses over HTTP.

- **A context past the length the model states is passed, not promised to run.** Plinth writes the number you set
  and adds no scaling, and the plan says the stated length; whether the engine starts there is the engine's own
  answer, and neither the fit nor this version measures it. Memory grows with the longer context, and a preset you
  did not choose is still capped at the stated length. Only llama.cpp has a control for extending past it.

- **YaRN has limits.** It is offered only by llama.cpp. Quality past the length the model states is not measured, a
  model that already scales positions is not scaled twice, and a model that states no length gets no guessed factor.

- **The Strata reader options have limits.** The image token limit is per picture and is not the conversation's
  length; a GPU reader spends the reader's own video memory, which neither the estimate nor the monitor counts; `0`
  means the engine's own no limit, not zero tokens; and a native pack offers neither field because the engine reads
  pictures itself.

- **Experts read from the files is a memory trade, not a speed setting.** Turning the switch off loads every expert
  into RAM. Plinth shows no figure for how much that adds, and it does not promise that either setting is faster on
  a given card.

- **Space, source and history are not always knowable.** A free-space or file-size figure that cannot be read stays
  unknown; an estimate can exceed free space without blocking the plan; automatic source choice needs identical
  files and may keep your order; an unreadable history keeps only the complete rows. A definite shortage still stops
  the plan.

- **Engine updates and official folders keep their own limits.** A package whose checksum cannot be verified is not
  installed, and a build whose version cannot be compared with the newest one is neither updated nor rolled back.
  **Go back** stops the running model and leaves it stopped. An official folder check covers one copy of that
  folder; another copy needs its own check, and a folder that is not verified is never imported. A PolyStrata update
  whose control tree cannot be proven stops before anything is written.

- **Specialist engines remain best effort off the verified path.** Basalt, Strata and PolyStrata were verified on one
  model family and one PC; on Linux, starting Strata or Basalt is still best effort. A Basalt conversion of a GGUF
  is about 37 GB and runs only after you agree; a Strata conversion today is about 25 GB and about 60 minutes.
  Plinth never starts a conversion by itself.

- **PolyStrata maps about 11.5 GB of per-layer table into RAM.** With less free memory than the verified run had it
  pages from disk, so loading is slower; Plinth warns rather than refusing. Strata has no such floor.

- **A two-card Strata start can still size a context past the model's trained window.** The verified GGUF declares
  1,048,576 tokens and Plinth caps there, while Strata treats 262,144 as the trained window unless rope scaling is
  passed, so the pair-sized context makes the engine warn. Keeping the context inside the trained window is the
  workaround; Plinth does not pass rope scaling for Strata.

- **Nothing here is a performance promise.** The figures this version shows are estimates from the files and the
  hardware, the engine's documented defaults, or sizes the engines themselves state. No speed or memory number is
  promised for a card that was not measured, and no answer quality is claimed for a cache word that was not measured
  on a model.

---

## 中文

### 这个版本是什么

0.1.10 是 0.1.9 之后的下一步，主要讲的是「启动前后那几秒」：Plinth 先检查什么、记住上一次启动成功时的什么、被中断的下载怎么接着用，
以及引擎或文件拒绝时它说什么。它还把四个引擎的参数页补齐了：每一个控件都说清楚自己知道什么，而你写的参数才是真正生效的那一个。它也不再
把你设置的上下文长度悄悄改小到模型声明的那一个，并让「准备」页启动它刚刚下载的那个文件。
0.1.9 的形状保留：一个桌面工作区一次只跑一个模型，两份实例定义和它们的网关仍是 0.1.9 的形状。它可以就地覆盖 0.1.9，这个版本不会让
任何模型重新导入或重新转换。

### 启动前后，把话说清楚

- **点「启动」之前，先有一句话告诉你下一步。** 这段话由占着端口的网关、已安装的构建记录和硬件事实拼出来：本地 API 没开、找不到可用
  的引擎构建、运行时文件缺失、引擎不支持这张卡或这个模型、端口被占、内存可能紧张。这些检查只是建议：真正能拒绝的只有启动本身和引擎，
  内存估算偏紧也照样让你启动。启动失败之后，同一段话给出第一个该试的动作——看日志、改启动参数、换引擎或者去「准备」——技术细节收进可
  去敏的折叠区。

- **上一次成功的启动可以借用一次。** 在已下载模型的详情里，**上次成功的设置**会把这台机器的这个模型文件、这个引擎、这个模型库里最后一次
  进入就绪时的启动值列出来做对比：上下文、GPU 层数、CPU 专家、缓存类型、Flash Attention、批大小、线程、同时请求数和预留显存。它只在
  你明确点击之后，对下一次匹配的启动生效一次；已保存的设置和正在跑的模型都不受影响，启动前可以撤销，退出 Plinth 也会清掉。可能覆盖这些
  值的额外启动参数会被点出来，不会藏着。每个模型库、模型文件和引擎各有一条记录；新的成功启动会替换它，记录损坏时报告而不会拿来用。

- **正在运行的模型不会被悄悄启动第二次。** 给正在运行的模型保存参数只写文件，并说明正在跑的引擎仍用启动时的选项；页面会把你送回工作区，
  在那里停止再重新启动，因为只有那里会读刚保存的文件。拿一个模型去覆盖另一个正在运行的模型会被一句话拒绝，并点出模型名和端口。

### 下载：看得见，也接得上

- **空间按文件夹所在的位置读。** 准备计划读的是模型库文件夹、或者它最近的已存在父目录所在盘的空闲空间，不是路径首字母，也不是根卷。它按
  盘列出峰值额外占用、空闲空间、能复用或续传的字节、临时文件、缓存副本和模型副本，以及给下载留出的余量。这些都是估算：确定的不足会带着盘
  符和数字停下计划，而只是估算超出空闲空间时只是可以继续的警告。读不到的空闲空间或文件大小保持「未知」——不写 0，也不编数字——**重新检查**
  会重读。硬链接共享空间；跨盘复制需要额外空间，所以缓存、临时文件和模型尽量放在同一块盘上。

- **下载经得起中途离开。** 暂停和继续保留已经写入的字节；取消保留可以续传的区段，重试会重新准备同一个文件并复用未完成的文件。历史按模型库
  保存，不是一张全局列表：刷新或重启之后，进行中的任务会重新核对，被中断的变成一条「已中断」记录，已完成、失败或取消的任务可以重试或打开
  所在文件夹。页面显示最近 30 天内最多 200 条，还能继续展开。清空历史删的是记录，不是文件。一行只会在拥有它的模型库里打开模型；在别的库、
  或者记录对不上时，它直说，而不是打开另一个模型。读不出来的历史文件会先复制到一边，再把完整的那几行留下重写。

- **自动选源是显式开关。** 打开「自动选择下载源」之后，Plinth 可能比较 Hugging Face 与 ModelScope（两边都允许时），或者同一注册表的两个
  镜像。只有同一个文件才够格：路径、大小和 SHA-256 都一样，而且各自按自己的提交解析。比较只读一小段样本，最多两秒，至少需要 64 MiB 余量，
  绝不会把样本字节写进未完成的文件，没有明确收益时也不改变顺序。持续的低速传输最多切换到已验证的备用源一次，下一个文件继续用这个对端。指定
  了源、存了 token 或者手动排了顺序就跳过比较。页面会写清楚是哪一边跑的，回退不会无声发生。

- **导入会说清楚它怎么处理了文件。** 导入之前，页面说明 Plinth 会尽量硬链接或复用文件，做不到时就地使用原文件。导入之后报告硬链接或复用
  了多少、有多少是就地使用、哪个源文件夹必须留在原处；位置说不清时保留警告。刷新过的条目会写成「已刷新」，不会重复添加。

- **同一个位置的两个下载会被区分开。** 第一个还在下载时，第二个要写同一位置的版本会直说，并请你稍后重试，而不是共用一个文件夹。

### 局域网聊天与长对话

- **网关提供一个浏览器聊天页。** 设置里在 API 地址旁边显示 `/chat` 地址。页面用局域网访问密钥登录，并保持一个短时的同源会话，与管理会话
  分开。密钥错误或者登录请求过大，都会在接收请求体之前被拒绝。停止回答会保留原来的问题和草稿；重试发出的是原来的问题，不是草稿，流式失败时
  两者都还在。更换管理密钥不会结束聊天，更换访问密钥会。

- **API 地址只在它真的在服务时显示。** 地址在网关绑定之后才发布，启动失败或监听关闭时就消失；端口被别的程序占着时，页面照实说，不会把这个
  地址当成 Plinth 的地址。复制按钮遵循同样的规则，没在监听的地址复制不到。

- **长对话可以总结后继续。** **总结前面的消息并继续**把较早的那部分换成摘要，保留最后一个完整的往来和草稿。它显示进度，可以停止，失败或取消
  时聊天原样不动。它为摘要、最近一轮、草稿和一次回复预留空间，并在有限轮数之后停下。只有在上下文上限已知时才提供压缩；带待发附件的聊天被排除，
  而且这些保护不能承诺分词器意义上的精确贴合。

- **手机上还能好好打字。** 页面跟着「真正看得见的高度」而不是屏幕：手机横屏、浏览器工具栏或软键盘占位时，输入框和发送仍保持原来的大小并留在
  可见区域内，对话和草稿也能跨过旋转保留下来。几何在浏览器里按手机尺寸的视口检查过，发出的页面也有自己的测试；真实局域网上的第二台物理设备的
  验收还没有做。

- **管理密钥可以自己设。** 设置和管理页都能设置、复制和更换管理密钥：20 到 128 个可打印 ASCII 字符，不含空格，并且与访问密钥不同。更换会
  立刻让旧密钥失效并结束管理会话，所以要用新密钥重新登录；保存失败会回滚到旧密钥。错误密钥的限制不变，但已登录管理页自己的轮询不再算作错误
  密钥，登录之前打开的页面也不再发管理读请求，所以同时开着几个标签页不会把地址锁住。

- **回环豁免下有一块只读管理面板。** 打开这个显式开关时，网关的 `/admin` 页面可以在登录之前显示状态、网络、模型和审计；所有写操作仍然需要
  登录，在另一个标签页登录之后这个页面就能改；退出登录又回到只读面板。认证、来源、CSRF 和写入规则一条都没有放宽。

### 模型、修订与文件

- **只有提交才算修订。** 固定到某个修订的下载按这一行写明的修订解析；那个修订里没有的文件会被拒绝，而不是拿同一个修订里的另一个文件顶替。
  固定值仍然优先于其他所有规则。

- **文件夹不是修订。** 命令行会把分支名写成文件夹，所以一个模型库里可能同时有 `main` 和 `v2`，里面放着同名文件。点击这种没有修订、又不是
  `main` 的行，现在会被一句话拒绝并且什么都不写，而不是保存一个文件夹的设置、下一次启动却读另一个。真正没有点名修订的选择仍沿用旧的
  「先找 `main`」默认值；固定了提交的选择在页面、保存、重开和启动之间都保持它自己的修订。

- **你点的是哪个文件，启动的就是哪个文件。** 模型库里没有的文件名会被拒绝，不会用同一个文件夹里的另一个文件来回答；点名了仓库的启动只会
  在那个仓库自己的导入里找，绝不会借用另一个仓库里同名文件；多量化选择器保存的是你选中的文件，不是卡片推荐的那个。模型库行已经不存在的
  选择会被拒绝——不换文件夹、不回 `main`、也不去下载。

- **「准备」页启动的是它刚刚下载的那个文件。** 当计划的修订是一个文件夹名而不是提交时——ModelScope 的 ref、命令行写出来的分支文件夹、导入自己的
  文件夹——「准备」页自己的启动过去会走旧的查找方式，可能启动 `main`，或者先碰到的那个文件夹，而页面说的是这一轮刚写好的那个。现在两条启动路径
  都带上模型库这一行自己的文件 id，原生和其他引擎那条路按计划里的文件夹自己的身份去查，固定了提交的计划仍然走固定查找。模型库没列出的文件仍用
  旧查找；这个辅助函数不会凭空换成另一个文件。

- **引擎跟着目标走，不跟着上一次选择走。** 从模型库行打开某个模型的启动参数时，用的是这个模型自己的引擎：先看它自己的启动文件，再看原生
  包的引擎，再看某个实例已经在服务的引擎，最后才用选模型时的同一套顺序。GGUF 不会凭扩展名得到引擎，已经存在的选择打开时不写任何东西。

### 引擎：更新、官方文件夹，以及 0.1.9 的 PolyStrata 安装

- **引擎更新会挑一个适合这台电脑的构建。** 设置 → 引擎更新会检查四个引擎。它点名这个平台和这个后端对应的包；如果最新发布里没有这台电脑
  可用的完整包，它直说，而不是装一个残缺的包。校验值必须来自 Plinth 信得过的来源——内置在应用里、在它已签名的引擎清单里，或者由 GitHub
  为该发布公布；只有镜像给的、或者根本没有校验值的一律不装。更旧或无法比较的版本也不装。下载并解包之后，新构建先跑一次启动自检；失败就
  继续用旧构建。正在跑的模型会停掉，在新构建上启动，起不来就把旧构建放回去再启动。无论哪种结果旧构建都保留，**回退**可以回到它；回退会
  停掉正在运行的模型，并且不会自己再启动。转换过的文件在新构建下会失效的，会在切换前连同原因一起点名；Plinth 绝不自己开始转换。

- **0.1.9 的 PolyStrata 安装可以就地更新。** 0.1.9 的模型库把 PolyStrata 控制组件存在当时那个文件夹名下，而一次启动真正读的控制树
  （`terminal`，里面有 `serve/server.py`）在它里面。更新现在会证明这棵树、并把它记进新构建，而不是记旁边那个更宽的组件文件夹——那个文件夹
  下面没有 `serve/server.py` 给启动读。证明不了的时候，更新在写出构建之前就停下，旧构建和它的文件夹原样保留；什么都不搬、不改名、不复制、
  也不删除。

- **没验证过的 Basalt 文件夹可以对照官方发布核对。** 引擎页会列出 Plinth 从没在这台电脑上装过的 Basalt 发布文件夹，但不启动、也不导入
  它。**对照官方发布核对**会问发布标签，也可以选一个这台电脑上已有的官方包。Plinth 联网查这个发布和它的校验值；在你确认了它显示的内容之后，
  才把这个文件夹的每个文件与官方包逐个比较——大小和 SHA-256 都要一致，而且文件夹里不能有包里没有的东西。你自己放进去的文件会让整个文件夹
  核对不过，Plinth 也不会删掉它。导入开始之前可以停止核对；任何一边变了都会重新要求确认。只有核对通过的文件夹才会被导入，导入之后它就是一个
  普通的构建。这个文件夹的每一份副本都要各自核对；不会新增或放宽任何信任来源。

### 参数只说知道的事

- **上下文长度是模型自己声明的那个。** 编辑器显示模型自己声明的长度以及它的来源——GGUF 文件头、Hub 配置、模型自己的元数据，或者原生包自己的
  文件头——不声明长度的模型就保持未知：Plinth 不猜，并说明只剩启动文件自己的上限。手写的长度是精确值；数字输入框是一份草稿，离开输入框时
  才提交一次，不是每敲一个键就提交，冲突没有解决时就带着两边的值留着，而不是悄悄停下。你设置的数字——在页面里、启动配置里，或者模型自己的
  启动文件里——就是启动真正要的那个数字：它不会再被改小到模型声明的长度。计划会把这个声明长度说出来，Plinth 自己不加任何 rope 缩放，能不能在
  这个长度上跑由引擎决定。没有被人选中的预设仍然封顶在声明长度，不声明长度的文件也不会被强加一个上限。命令预览就是启动真正构建出的那条命令，
  它会补上 Plinth 探测到的显卡编号和模型自己的附属文件。

- **Basalt 的页面打开时用的是启动真正写入的上下文。** 它的默认值是这个预设自己的值（平衡 2048，低显存 1024），不是显卡的推荐值；旁边的说明会
  点出这张卡的推荐值只是建议：没有设置长度的保存不写上下文，所以推荐值永远不会变成一项设置。**同时请求数**是 Basalt 这一个实例自己的
  `max-running`，只有你设了才写；说明会讲清楚它是并发请求，不是更多模型实例，Plinth 也不会从它推出数字或显存。MTP 草稿模型是按模型文件选择
  的：自动沿用接口已经核对过的构建，关就绝不做，开只在核对过的构建上要求，其他构建在转换之前就拒绝；如果转换器没有显示出它需要的接口，整轮在
  转换任何东西之前就停下。原生 `.basalt` 包原样使用，这项设置只改变 GGUF 的转换。

- **llama.cpp 提供十个对话缓存精度词，而你写的参数才是生效的那一个。** 缓存控件列出这个构建接受的十个词，估算用引擎自己的块大小；它们只属于
  llama.cpp，其他引擎各自保留自己的列表。你写的推理参数——上下文、批大小、线程、Flash Attention、缓存类型、GPU 层数、内存里的专家、草稿层、
  推测类型、设备、投影位置——就是生效的那个值：Plinth 去掉自己那份同名选项，再把你写的接在后面，所以预览、计划和估算看的是同一组值。Plinth
  算不出大小的缓存词照样传下去，估算标记成未知并带上原因，而不是编一个数。为另一个引擎保存下来的缓存词不会被替换，而是原样保留：页面说明它是哪个
  词、哪个引擎不接受它、那个引擎接受哪些词，带着它启动会被拒绝，理由与页面说的是同一条。始终属于边界、任何写法都会被拒绝的是：模型文件和它的来源、
  监听地址和端口、别名、嵌入模式、PLE 张量、投影与草稿文件、引擎自己的界面、`/slots`、`/metrics`、认证/TLS/CORS，以及多模型路由。

- **YaRN 是按需开启的。** 只有 llama.cpp 提供**扩展上下文（YaRN）**。当你写的目标比模型声明的长度更长时，Plinth 以那个声明长度为基准只写一次
  llama.cpp 的 rope 参数，启动就按你写的目标去要；清空输入框就回到模型自己的长度。Plinth 不承诺引擎能在这个长度上启动：结果以引擎自己的回答为
  准，超出声明长度的质量也没有测量。它拒绝在已经自带位置缩放的模型上再叠一层，拒绝为不声明长度的模型猜一个系数，也拒绝不比原来更长的目标。你
  自己写在额外参数里的 rope 参数优先，Plinth 就不再写自己那份。内存也会随更长的上下文增长。

- **Basalt 的缓存精度是一个真实的选择。** Basalt 在不变的 fp16 默认值旁边提供 nvfp4，并把选中的词写进 Plinth 生成的配置里模型条目的 `kv`
  键。说明只讲已知的事：Basalt 只对一张卡记录了 nvfp4，它没有 nvfp4 的批注意力核，速度、内存和回答质量都没有测量。nvfp4 和 kv-resident
  一起用时引擎会拒绝，所以这一对 Plinth 写成 fp16。正在运行的 Basalt 不会通过 HTTP 报告它用的精度，要看它自己的日志。

- **Strata 的 GGUF 路线现在显示它本来就能接受的启动选项，而且没人设的值不写参数。** 预留显存、给系统留的内存、对话缓存、预填充、池线程和显卡都
  可以改，留空就让引擎自己的策略说了算：控制端在 Windows 上的规则决定留多少内存，对话缓存由引擎自己按空闲内存定大小，预填充和显存余量也各有
  自己的默认。你设的数字只写一次，并且上下文和估算用的就是它，所以计划和启动不会各说各话。PolyStrata 保留它更旧的默认值，不接受 `--device`
  参数，而是用运行时的可见性变量绑定你选的卡，由引擎自己把模型铺到这些卡上。

- **专家开关就是一行写清楚的内存代价。** Strata 的 GGUF 路线一直传 `--mmap-experts`：专家权重从模型文件映射，需要时由系统文件缓存读取。参数页
  现在把这个开关摊成三个答案——Plinth 的默认（开）、开、关。关掉就是完全不写这个参数，引擎于是把每一个专家都装进内存：它需要的内存按这些专家权重
  的大小增长，而不是留给文件缓存处理；Plinth 不会为这个增长写任何数字。你自己写在额外参数里的开关才是生效的那个，计划会直说，而不是悄悄给出两个
  答案。关掉和不写这个参数是同一次启动，这是有意的。

- **图像阅读器跑在哪里、一张图能变成多少词，由你决定。** Strata 的 GGUF 路线把图片交给一个单独的阅读器程序。参数页可以选择它跑在哪里——Plinth
  默认的 CPU 阅读器，不占显存，或者显卡，用阅读器自己的显存（上面那个估算不算这部分）——以及一张图最多能变成多少个图像词：留空是 Plinth 的 300，
  也就是之前每次启动写的那个值，`0` 是引擎自己的「不限」，原样传下去。两者都是按张算的，既不是对话长度，也不是显存数字。不会写显卡编号：GPU
  阅读器起不来时，引擎自己回落到 CPU 阅读器，图像上限保持不变。原生 Basalt 包由引擎按自己的分区表读图，所以这两项对它不出现，PolyStrata 保留
  它原来的 CPU 分区。

- **视觉跟着包和正在跑的引擎走。** 原生 Basalt 包按它自己的分区表读——有视觉塔、没有视觉塔、或者读不出来——而不是看扩展名。自动和关闭是分开的
  两件事：只有当包里有视觉塔、并且选择是自动时，启动才写这个视觉请求。仓库在修订根目录、量化文件夹之外发布的那一个投影文件也会被找到：自动先在
  模型自己的文件夹里找，再看这个共享文件，偏好顺序是 f16、bf16、q8_0。你自己点名的投影文件可以是模型库里任意一个文件，保存过的选择在命令行
  启动时同样生效。正在跑的那次会被问它到底能读什么，纯文本引擎的聊天会拒绝图片；被拒绝的那一轮留在屏幕上，文字回到输入框，下一次纯文本照常发出。
  保存下来的视觉选择只属于下一次启动，跟这次正在跑的无关。

### 界面

- 一套动效系统覆盖导航、标签页、对话框、列表和新手引导轨道，并且遵守系统的「减少动态效果」设置。引导轨道只认这一次会话真正走过的步骤，所以
  被恢复、取消或失败的引导不会凭空点亮没走过的节点，引导也可以从「帮助」里接着走。监控台的上下文数字和速度属于正在跑的引擎，上下文按请求显示，
  引擎没报告速度时就直说没有，而不是显示一个数字。

### 升级与兼容

- **Windows。** 按当前用户的安装包就地覆盖 0.1.9，仍然不需要管理员权限。设置、模型、引擎构建、模型库、实例定义和每个模型的启动文件都留在原处。
  新增的文件是「上次成功的启动记录」和按模型库保存的下载历史；这个版本不会重写模型、重新转换或者重新导入。0.1.9 的实例数据，包括 `default.json`
  和其中的定义，继续可用；0.1.9 模型库里的 PolyStrata 控制组件也能在原位置被认出来。

- **Linux。** 还是同样的 `.deb` 和 AppImage，用 Ubuntu 24.04、glibc 2.39 构建。支持 Ubuntu 24.04 及更新版本和 Debian 13 及更新版本；Debian 12
  及更早版本跑不了这个构建。仍然没有 macOS 版本。Linux 包没有签名；应用会检查已签名的更新清单，以及清单里的 SHA-256 和字节数。核对通过之后
  AppImage 自己替换自己，`.deb` 则把 `apt install` 命令给你、由你来跑。Plinth 从不执行 `sudo`。

- **签名与警告。** Windows 安装包仍然没有 Authenticode 签名，所以首次运行可能弹 SmartScreen 警告；要核对的是发布页上的 SHA-256。应用的更新清单
  与安装包分开，用应用内置的密钥验证通过之后，才会使用清单里的任何 URL 或校验值。

- **桌面端仍然不做的事。** 一次只启动工作区里的一个模型。实例定义和 `plinth serve --instances` 仍然面向 API 与命令行客户端；只有 llama.cpp
  走引擎契约，Strata、PolyStrata 和 Basalt 仍走各自的启动路径。两个实例仍是受支持的形状；没有任何东西在它们之间调度，运行管理页不会创建或
  删除定义，桌面端自己的聊天仍然用工作区的模型。

### 已知限制与风险

- **回环豁免没有改变，仍然是第一个要读的风险。** 它默认关闭，桌面端没有对应开关。为需要密钥的网关打开它之后，本机上的一个程序可以不要访问密钥、
  也不要 `/admin` 登录就启动、切换或停止正在跑的模型；它不增加修改模型文件的办法，其他设备拿不到这个豁免，未签名的 `/admin` 页面也仍然禁用它
  的写控件。这是这个开关一直以来的行为，是有意保留的，也不是「无密钥局域网模式」。每个接受这个参数的命令，命令行帮助都会写清楚它允许本机程序
  做什么；生效期间 `plinth status` 会打印警告，`/admin` 页面说同样的话。这是警告，不是修复：只有当你信任这台电脑上每一个用户和程序时才打开它。

- **局域网聊天在本地网络上是明文 HTTP。** Plinth 不加密访问密钥，也不加密对话；请在信任的网络上使用。这个版本还没有在真实局域网里用第二台物理
  设备验收过；页面、它的权限边界和它的手机布局都只在一台机器上验证过。手动摘要把最后一个完整的往来和草稿保留下来并预留空间，但这些保护不能承诺
  分词器意义上的精确贴合；上下文上限未知时它不可用，带待发附件的聊天也被排除。

- **自动加载的估算只是建议，不是闸门。** 请求点名一个没有运行的模型时，`models fit` 和结论卡会显示估算，启动仍然交给引擎，引擎自己的回答才算数。
  需要先准备的模型、不可用的引擎和读不出来的显存数字仍然会拒绝。

- **上次成功的设置只覆盖一小段。** 额外的启动参数可以覆盖这些值，预览会说出来。每个模型库、模型文件和引擎各一条记录；不会自动生效，而且只有
  启动真正到达就绪之后才会写。

- **Basalt 的缓存精度有边界。** nvfp4 是按请求传下去的，fp16 仍然是默认值。引擎只对一张卡记录了 nvfp4，也没有它的批注意力核，Plinth 不对它的
  速度、内存或回答质量作任何承诺。nvfp4 和 kv-resident 一起用时写成 fp16，因为引擎拒绝这一对。正在运行的 Basalt 不会通过 HTTP 报告它用的精度。

- **超出模型声明长度的上下文只是「照写的传下去」，不保证能跑。** Plinth 写出你设的数字、不加任何缩放，计划会说出声明长度；能不能在这个长度上启动，以
  引擎自己的回答为准，显存估算和这个版本都没有测量它。内存会随更长的上下文增长，没有被人选中的预设仍然封顶在声明长度。只有 llama.cpp 有越过
  声明长度的控件。

- **YaRN 有边界。** 只有 llama.cpp 提供。写出的是你要的目标，不是能跑起来的承诺；超出模型声明长度的质量没有测量；已经自带位置缩放的模型不会被
  叠第二层；不声明长度的模型不会得到猜出来的系数。

- **Strata 阅读器选项有边界。** 图像词上限是按张算的，不是对话长度；GPU 阅读器花的是阅读器自己的显存，估算和监控都不计这部分；`0` 是引擎自己的
  「不限」，不是零个词；原生包不提供这两项，因为图片由引擎自己读。

- **「专家从模型文件读取」是一笔内存账，不是速度开关。** 关掉它会把这个模型的每个专家都装进内存。Plinth 不会显示这会多占多少，也不承诺在某张卡上
  哪一种更快。

- **空间、来源和历史并非总是可知。** 读不到的空闲空间或文件大小保持未知；估算可以超出空闲空间而不阻止计划；自动选源要求两边是完全相同的文件，也
  可能保留你原来的顺序；读不出来的历史只保留完整的那几行。确定的空间不足仍然会停下计划。

- **引擎更新和官方文件夹各有边界。** 没有办法核对校验值的包不会安装；版本无法与最新构建比较时，既不更新也不回退。**回退**会停掉正在运行的模型，并且
  让它保持停止。官方文件夹核对只覆盖这个文件夹的一份副本；另一份要各自核对；没核对过的文件夹绝不导入。PolyStrata 的控制树证明不了时，更新在写出
  任何东西之前就停下。

- **专用引擎仍然在已验证路径之外，属于尽力而为。** Basalt、Strata 和 PolyStrata 只在一个模型家族、一台电脑上验证过；在 Linux 上启动 Strata 或
  Basalt 仍然是尽力而为。把一个 GGUF 转成 Basalt 约 37 GB，只在你同意后才开始；Strata 的转换目前约 25 GB、约 60 分钟。Plinth 绝不自己开始转换。

- **PolyStrata 会把约 11.5 GB 的逐层表映射进内存。** 空闲内存比验证时少时它会从磁盘换页，加载因此变慢；Plinth 只警告，不拒绝。Strata 没有这个
  下限。

- **双卡 Strata 启动仍可能把上下文设到模型训练窗口之外。** 已验证的 GGUF 声明 1,048,576 个词元，Plinth 也封顶在那里，而 Strata 在不传 rope
  缩放时把 262,144 当作训练窗口，于是按双卡算出的上下文会让引擎警告。把上下文留在训练窗口之内是当前的绕法；Plinth 不会为 Strata 传 rope 缩放。

- **这里没有任何性能承诺。** 这个版本显示的数字，是从文件和硬件算出来的估算、引擎有记录的默认值，或者引擎自己声明的尺寸。没有测量过的卡不承诺速度
  或内存数字；没有在某个模型上测量过的缓存精度也不承诺回答质量。
