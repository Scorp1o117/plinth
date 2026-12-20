# plinth-engines

Engine adapters, a process supervisor and the unified local API gateway (ADR 0002, section
"plinth-engines"). llama.cpp is the general engine. Strata (native pack and GGUF-derived routes),
PolyStrata and Basalt are ported from the Node prototype and are verified with one model only:
Qwen4-35B-A3B from SC117 (see "Qwen4 engines" below). Their checks for other models are warnings, not
refusals.

## Which engine Plinth recommends

One function, `src/recommend.rs`, decides the order every place that chooses an engine uses (`plinth run`
without `--engine`, `plinth models fit`, the gateway's auto-load, the desktop's model cards, prepare
screen and Studio):

| this PC | order |
| --- | --- |
| an RTX 50 (NVIDIA compute capability 12.x) | PolyStrata, Strata, Basalt, llama.cpp for a GGUF; Basalt alone for its native pack |
| an RTX 40 or 30 (Ada, Ampere) | PolyStrata, Strata, llama.cpp |
| an RTX 20 (Turing) | Strata, PolyStrata, llama.cpp |
| a GTX 10 or V100 (Pascal, Volta) | Strata (its CUDA 12 package), PolyStrata (listed, no CUDA 12 package), llama.cpp |
| an AMD Radeon (RDNA 3, RDNA 4, integrated) | Strata, PolyStrata, llama.cpp |
| an AMD Radeon of RDNA 2 | llama.cpp, Strata, PolyStrata |
| an AMD Radeon of RDNA 1 | PolyStrata, llama.cpp, Strata (listed, no package) |
| an Intel Arc Battlemage G31 | Strata (SYCL), llama.cpp |
| another Intel GPU, or no card | llama.cpp |

The order is a function of the card class (`src/hwclass.rs`) and of which engines document the model's family
(`src/families.rs`, as data). When Basalt is the only specialist for a GGUF, llama.cpp comes first and Basalt
remains available for conversion. If the GPU target is unknown, llama.cpp comes first, with Vulkan when a GPU
was detected. The specialist probes explain which hardware details they could not confirm. An entry stays only while the engine can run the model: its own `probe_model` (the card class, a driver,
the file format) and the model family its Windows package documents (`.strata` and `.basalt` packs, and the
architectures in `families.rs`, such as `qwen4exp`). A file set outside an engine's *verified* set stays listed
with a warning — the limits audit's warnings are not turned back into removals.
The first entry is the default; a choice the person made (the desktop's per-model selection, a CLI
`--engine`, a saved profile) always wins and is remembered. A start that fails before the model is ready
offers the next entry (`recommend::next_after`) and never
switches by itself. The gateway's auto-load, which may not convert, takes the first entry that can
start right now (`recommend::startable_now`), so llama.cpp serves a request until a better engine's
files are prepared.

```
src/adapter.rs      EngineAdapter trait (with `probe_model`), Progress
src/types.rs        EngineId, Support, FoundBuild, BuildRef, InstalledBuild, ModelFiles, LaunchOptions,
                    Preset, PrepPlan, Prepared, LaunchSpec (command line, run-folder files, .bat export)
src/hardware.rs     HardwareFacts: the few hardware fields the adapters read (see Deviations)
src/gguf.rs         GGUF header reader (architecture, layers, experts, tensor sizes); header only
src/llama_cpp/      adapter, pinned release assets and hardware choice (catalog.rs), find/import/install (builds.rs)
src/qwen4.rs        the pinned Qwen4-35B-A3B files (names, sizes, SHA-256), the engine gate (packages, cards, driver), plain-language refusals
src/hwclass.rs      the card classes the order is decided on: NVIDIA generation, AMD gfx family, Intel Arc, and which package each needs
src/families.rs     which engines document which model family, as data
src/recommend.rs    the order engines are recommended in on this PC (card class x model family -> ... llama.cpp last)
src/fit.rs          before a start: does the plan fit the free video memory and RAM now
src/engine_build.rs multi-part engine builds (hardlinked tree + `engine.json` with components)
src/derived.rs      derived-artifact folders with a `plinth-core` stamp; adoption of an earlier build's files
src/control.rs      what Strata and PolyStrata share: the Python control server, run config JSON, presets
src/strata/         Strata adapter (native pack and GGUF-derived routes)
src/polystrata/     PolyStrata adapter
src/basalt/         Basalt adapter (convert once, then run; no gate)
src/download.rs     Downloader trait + plain reqwest stand-in (resume, SHA-256 check)
src/supervisor.rs   start/stop/status, free port, health polling, run folder logs, crash capture,
                    pushed `EngineEvent`s (started, ready, crashed, stopped); the cleanup task
                    owns the child, the job and the model's locks until the job is empty
src/job.rs          Windows Job Object (kill-on-close)
src/gateway/        loopback gateway, SSE proxy, Anthropic <-> chat translation, JSONL access log
src/host.rs         EngineHost: adapter + supervisor + gateway, `switch_to`, `events()`, `update_engine`
src/active.rs       `engines/<engine>/active.json`: which build is active, which one rollback returns to
src/update/         update checks (GitHub, 24 h cache), update with start-up test, rollback, known issues
data/known-issues.json  known problems per engine version and what clears them
```

CLI (in `plinth-cli`, `src/engines.rs`):

```
plinth engine list    [--library DIR] [--scan DIR]... [--json]
plinth engine import  [--engine llama_cpp|strata|polystrata|basalt] [DIR] [--python P] [--control DIR] [--converter DIR]
plinth engine adopt   strata-gguf|polystrata|basalt <ready.json> [--skip-output-hash]
plinth engine install [--backend cpu|vulkan|cuda12|cuda13]      # llama.cpp only
plinth run <gguf|.strata> [--engine llama_cpp|strata|polystrata|basalt]   # default: the recommended engine
          [--preset balanced|long_context|low_vram] [--print-only | --smoke]
plinth engine check-updates [--engine E] [--refresh] [--json] [--settings FILE]
plinth engine update   llama_cpp [--to <b12971|12971|v1.1.1>] [--backend B] [--smoke-model GGUF] [--json]
plinth engine rollback llama_cpp [--json]
plinth gateway [--listen 127.0.0.1:17870] [--backend-port N] [--translate-messages] [--access-log FILE]
```

`--library` (or `PLINTH_LIBRARY`) is required; `--scan` (or `PLINTH_ENGINE_SCAN`) adds folders to look
in for existing builds. Nothing writes outside the library. `plinth run` stops on Ctrl+C, Ctrl+Break
or closing the console window.

## llama.cpp adapter

* **Pinned release `b12971`** (commit `b9fcf77a4`): CUDA 12.4, CUDA 13.5, Vulkan and CPU Windows
  assets with URL, size and SHA-256 in `llama_cpp/catalog.rs` (taken from the prototype's
  `install-manifest.json`). A download is kept only if its SHA-256 matches.
* **Choice by hardware** (`catalog::choose`): NVIDIA with compute capability >= 12.0 and driver >= 610
  gets CUDA 13; NVIDIA with driver >= 551 and compute capability >= 5.0 gets CUDA 12; other GPUs, or
  an NVIDIA card whose driver cannot be confirmed, get Vulkan; no GPU gets CPU. Reasons are plain
  sentences. The driver thresholds are the prototype's `minDriver` values.
* **discover_existing** scans the library, the folders given with `--scan`, and `PATH`, and only
  reads: it runs `llama-server --version` and lists files.
* **import** hardlinks the files into `<library>/engines/llama_cpp/<version>-<backend>/` (no extra
  disk) and falls back to a reference in `engine.json` when the volumes differ. The source folder is
  never written to.
* **Presets** (`balanced`, `long_context`, `low_vram`) set a starting context (4096 / 32768 / 2048), batch
  sizes, and how much of the model goes on the GPU: `-ngl 99` when it fits, otherwise `--n-cpu-moe N` for
  mixture-of-experts models (attention and shared weights stay on the GPU, expert weights of the first N
  layers stay in RAM) or a partial `-ngl` for dense models. The split is computed from free video memory
  minus a reserve of 512 MiB compute buffer + KV-cache estimate (at the launch's cache type) + a per-preset
  margin; `low_vram` caps the budget at 6 GiB. `-ot per_layer_token_embd=CPU` is added when the model has
  that tensor. Explicit `--gpu-layers`, `--n-cpu-moe` and `--context` override the preset.
* **Balanced context is the most that fits.** Nobody chose a context: from 4096 up the ladder to the
  model's training length, the launch takes the longest context at which the same layers stay on the card
  (within a tenth), the conversation memory fits the free video memory beside them, and the cache takes a
  quarter of the free RAM at most. Without a training length or a free-VRAM reading it stays at 4096; a
  context someone gave always wins as it is (a number past the stated length is said, and no scaling is
  added on its own); a preset nobody chose is capped at the training length.
* **Tuning is a setting.** Cache type (`--cache-type-k/-v`), Flash Attention (`-fa`), batch (`-b`, with
  `-ub` pulled down when it is smaller), threads (`-t`) and parallel slots (`-np`, default 1) come from the
  settings screen, the model's launch profile (`plinth models profile save --cache-type/--flash-attn/
  --batch-size/--threads`) or `plinth run` with the same four flags; an empty value is Plinth's own default and
  adds no flag. A quantized cache with Flash Attention explicitly off is a plan warning (llama.cpp refuses
  that start). The vision projector's own place is a tuning field too (`projector_on_cpu`): "on" gives
  `--no-mmproj-offload` alone, with every layer still on the card, and "off" gives nothing even on a launch
  that has to stay on the processor - the person's choice wins in both directions. Unset keeps Plinth's rule
  (a processor launch keeps the projector in system memory too), and a model without a projector adds no
  flag whatever the choice.
* **The fit estimate is the launch's own.** `fit` takes the Flash Attention setting (`-fa on/off`) and the
  micro-batch (`-ub`) from the same resolved launch the adapter builds its arguments from: FA off materialises
  the score matrices and costs video memory, and a smaller `-b`/`-ub` shrinks the compute and sliding-window
  buffers. It never estimates an FA-on launch for a start that turns FA off. The specialist engines take the
  Strata table together with the micro-batch that table is the conservative value for (512), or the `--prefill` a
  person set, and never llama.cpp's 256 (see the Estimator note below). An estimate that settles on the
  processor (`CpuOnly`) is only turned into a processor start for llama.cpp, which has `-ngl 0`; the specialist
  engines are card engines and keep their real video-memory check.
* Flags proven by the prototype on this machine: `-np 1`, small `-b/-ub`, explicit `-c`,
  `-ot per_layer_token_embd=CPU`, partial offload. `--no-webui` is added (the backend is only reached
  through the gateway).

## Gateway

Loopback `127.0.0.1:17870` by default (configurable). Any other listen address (`0.0.0.0` or one
LAN address) is refused unless remote access is switched on with an access key, see "Remote
gateway" below. Requests from this PC whose
`Host` is not local, or whose `Origin` is a non-local web page, get 403; local origins get CORS
headers. `/v1/models` (empty list when nothing runs), `/v1/chat/completions`, `/v1/completions`
and `/v1/embeddings` are proxied with streaming bodies; `/v1/messages` is passed through when the
engine answers it (probed once per instance with a deliberately invalid request) and translated to
chat completions otherwise, including streaming. `--translate-messages` forces translation.
`/health` and `/plinth/status` report the gateway and the active backend. Access log: one JSON line
per request in `<run>/access.jsonl` (time, method, path, status, ms, stream, requested model,
backend port, bytes out, `client_aborted`, `client`, `remote`, `auth`), never prompt or answer text
or a key.

Translation limits: reasoning text is dropped (no `thinking` blocks), `count_tokens` is not
translated, images are forwarded as `image_url` parts.

## Metrics (`metrics` module)

`EngineHost::new` starts a `MetricsService` (std threads, no Tokio needed) and wires the gateway
to it; `host.metrics` is the handle (cheap to clone). The desktop gets everything as serde types.

**Events** (`MetricsService::subscribe()` returns a broadcast receiver of `MetricsEvent`; the
desktop forwards them to the webview under these names):

| event | payload | when |
|---|---|---|
| `metrics://sample` | `Sample`: per-GPU VRAM used/total, GPU util %, memory-controller util %, temperature, power; RAM used/total; engine process (group) RSS and CPU %; Plinth's own process; the `ModelStatus` | every interval (default 1 s, 0.5 to 5 s, `set_interval`) |
| `metrics://request` | `RequestRecord` | when a gateway request finishes |
| `metrics://state` | `ModelStatus` | when the model state, request count or context changes |

**Model state** (`ModelStatus.state`): `idle` (nothing loaded), `loading` (with `loading_progress`
0..1 only if the engine prints a percentage in its log; llama.cpp b12971 prints none, so it is
`null` and the UI should show elapsed time), `ready`, `generating` (a request is in flight or a slot
is busy), `error` (crash or failed start, with the log tail). Also the exact in-flight request
count, `ctx_used`/`ctx_max` (from the engine's `/slots`: for llama.cpp b12971 `n_prompt_tokens` is
the number of tokens the slot holds, prompt plus generated; `ctx_source` says `slots` or
`last_request`), slots busy/total, last and average speed, and the engine's own averages when it was
started with `--metrics`.

**Sources.** GPU: NVML (`nvml-wrapper`, loads `nvml.dll` at run time) if it loads; otherwise one
long-running `nvidia-smi --query-gpu=... --format=csv -lms <interval>` child (in a job object, ended
with the service, never one process per sample); otherwise Windows performance counters (PDH) for
non-NVIDIA adapters, which give used video memory and utilisation per adapter (total memory and name
only when there is exactly one such adapter). No source: `gpus` is empty and the UI says
"unavailable". Engine RAM/CPU: the processes of the engine's job object.

**Per-request records** (`RequestRecord`): time (UTC), client address, `remote`, model, requested
model, engine, method, path, `stream`, `translated`, prompt/completion/cached tokens,
`tokens_estimated`, `ttft_ms` (+ `ttft_source`: `measured` at the gateway for streams, `engine` from
the engine's prompt time otherwise), `prefill_tps`, `decode_tps` (+ `speed_source`), `total_ms`,
status, error, `client_aborted`. Token counts and speeds come from the engine's `usage` and
`timings` (llama.cpp sends `timings` in the last SSE chunk and `usage` only in the JSON answer;
prompt tokens = `prompt_n + cache_n`). Only when the engine reports no count are they estimated
from characters, and then `tokens_estimated` is true.

**Storage: append-only daily JSONL**, not SQLite. `<library>/metrics/requests-YYYY-MM-DD.jsonl`
(every request) and `samples-YYYY-MM-DD.jsonl` (one `SampleRow` per minute: averages and maxima),
UTC days. Reasons: the volume is tiny (about 1 KB per request, 1 KB per minute), a bundled SQLite
would add a C build to a static-CRT MSVC setup, a line append is crash-safe and the CLI can read
while the app writes, and pruning is deleting files. Retention 30 days (`MetricsConfig.retention_days`),
pruned on start and at each UTC midnight. The live samples of the last 15 minutes are kept in a ring
buffer in memory; the minute in progress is not on disk yet (queries on the service include it, the
CLI does not). If the folder cannot be written, the numbers stay in memory.

**Queries** (all on `MetricsService`): `latest()`, `recent_samples(minutes)`, `model_status()`,
`recent_requests(n)`, `query_requests(from_ms, to_ms)`, `query_request_series(from, to, bucket,
tz_offset_minutes)` and `query_samples(...)` with `Bucket::{Minute, Hour, Day}` (day buckets start at
local midnight: pass the offset, `metrics::sys::local_utc_offset_minutes()` gives this PC's),
`export_requests_csv`, `export_samples_csv`, `export_to_file`. CSV cells that start with `= + - @`
get a leading `'` (spreadsheet formula injection). `status()` reports the sampler's own cost.

**Cost, measured** (release build, RTX 5070 Ti, NVML, 1 s interval): 60 samples took 3.0 ms of
sampler time in 59 s (0.005% of one core); the whole `plinth metrics live` process, including
loading NVML, used 125 ms of CPU in 59 s (0.21% of one core). Under a 6 x 3000-token streaming load:
sampler 3.1 ms in 41 s (0.008%). `nvidia-smi` fallback: the one child used 15.6 ms of CPU in 10 s
(0.16%); PDH: 13.8 ms of sampler time in 15 s (0.09%). Windows counts thread time in 15.6 ms ticks,
so `MetricsStatus` also reports the wall time spent inside the sampler (`overhead_busy_*`).

## Remote gateway (opt-in)

Off by default. Settings are `plinth_runtime::settings::RemoteSettings` (`Settings.remote`):
`enabled`, `listen` (`127.0.0.1`, `0.0.0.0` or the address of one local adapter), `access_key`,
`loopback_exempt` (default false), `management_remote` (default false), `management_key`,
`max_body_mib` (64), `auth_failures_per_minute` (10). The port is the existing `gateway_port`.
`Settings::enable_remote(listen)` generates the key the first time (32 random bytes from the
operating system, base64url, 43 characters) and returns whether it did, so the settings page can
show it once. Keys are hidden from `Debug`, never logged, and never in an error message.
`GatewayConfig::from_settings` builds the gateway config; `Gateway::start` refuses remote mode
without a key and refuses a non-loopback address unless remote mode is on and the address is one of
this PC's. `Gateway::set_security` changes keys and limits while it runs.

* Every request needs `Authorization: Bearer <key>` or `x-api-key: <key>`, compared in constant time
  (SHA-256 of both sides, then a fold). Wrong or missing: 401 with `{"error": {"message", "type", "code"}}`
  and `WWW-Authenticate`. This includes `/health` and `/plinth/status`. `OPTIONS` preflights carry no
  credentials and get no data. Requests from this PC (loopback) need the key too unless
  `loopback_exempt` is set. That switch is opt-in and changes more than the key: the local-proof gate also
  admits a same-origin management request from this PC as the `/admin` page's own request (`Auth::Exempt`),
  so a program on this PC that can send what the local page can send may stop or load models, switch models
  or change settings with no key and no sign-in. No other device gets it, and the unsigned page's write
  controls stay disabled. It is not the no-key LAN mode (`lan_require_key = false`, which admits private LAN
  clients without a key). Only enable it when every other user and program on this PC is trusted.
* Per-address limit on wrong keys: 10 in 60 s, then 429 with `Retry-After`, also for the right key
  while the window lasts.
* Request bodies over `max_body_mib` get 413 before anything is read (by `Content-Length`; the
  streamed body is also capped).
* **Inference vs management.** Inference routes: `/v1/*`, `/health`, `/plinth/status`. Management routes:
  everything under `/plinth/v1/` (below). Another device gets 403 `management_remote_disabled` on a
  management route unless `management_remote` is on, and then needs `management_key` (a separate
  key; the access key does not open management, the management key does not open inference). From
  this PC the access key is enough while no management key is set.
* The listener on a non-loopback address holds its port exclusively (`SO_EXCLUSIVEADDRUSE`). Without
  it, Windows lets another program bind `127.0.0.1:<port>` next to our `0.0.0.0:<port>` and take this
  PC's traffic; this was seen on the development machine, where a desktop dev build did exactly that
  on 17870.
* The access log marks remote clients (`"remote": true`, `"client"`, `"auth"`).

**Management API** (`Management` trait, implemented for `EngineHost` by `manage::HostManager`, attached
with `HostManager::attach_llama_cpp(&Arc<EngineHost>)` or `attach(host, factory)` with your own adapter
factory; without it these routes answer 501):

| route | answer |
|---|---|
| `GET /plinth/v1/status` | gateway, backend, remote flags, `ModelStatus`, `load` state |
| `GET /plinth/v1/models` | `{"data": [{"id", "name", "size_bytes", "shards"}]}`: GGUF files in `<library>/models`; the id is the path below `models/` with `/`; absolute paths are never sent |
| `POST /plinth/v1/models/load` | `{"model": id, "engine"?, "preset"?, "context"?, "alias"?, "wait"?}`: loads or switches. 202 at once, or 200 when `wait` is true and the model is ready. 400 for `..`, drive letters, absolute paths; 404 unknown; 409 while another load runs; a failed start shows in `load` of `/status` with the engine's message |
| `POST /plinth/v1/stop` | stops the model |
| `GET /plinth/v1/metrics` | `{"sample", "model", "status"}` |
| `GET /plinth/v1/metrics/history?since=1h&bucket=minute&tz_offset_minutes=480` | resource rows |
| `GET /plinth/v1/metrics/requests?since=1h[&bucket=hour][&limit=200]` | request records, or the per-bucket series |
| `GET /plinth/v1/metrics/live` | `{"requests": [LiveRequest], "decode_tps"}`: the requests running now with their speed so far |

Only llama.cpp can be loaded through it in this version (the Qwen4 engines need their own setup).

### The managed Web UI (`/admin`, 0.1.8)

`GET /admin` is served by the gateway itself: plain HTML, CSS and two ES modules (`web/admin`), no build step, no
third-party code, no framework. It completes what 0.1.7 started: the dashboard, the model library and the program's
settings, all protected by the management key.

**Sign-in and sessions.** `POST /plinth/v1/admin/login` takes `{"key": "<management key>"}` (a gateway that only has an
access key accepts that one too) and answers with an `HttpOnly`, `SameSite=Strict`, `Path=/` session cookie (`Secure`
added when the browser reached the page over HTTPS through a reverse proxy on this PC) and a CSRF token in the body. The
browser never stores the key: nothing is written to `localStorage` or `sessionStorage`, and the key is never logged, echoed
in an error, or part of any answer. Sessions are 32 random bytes, compared in constant time, live in this process only
(8 h idle / 12 h at most by default, `GatewayConfig::session_timings` for tests), and a restart forgets them. A new
management key ends every session. Wrong keys are limited per client address (5 in 5 minutes, then a 5-minute lockout with
`Retry-After`). A signed-in page sends no key: on the management routes its session stands in for the key, and the page's
own reads are not counted against the limit on wrong keys above (which stays as it is, and holds for a limited address's
session too).

**CSRF.** Every request that changes something through a session must carry `x-plinth-csrf` with the token the login
answer handed out; the gateway compares it in constant time, and the page sends nothing else. A foreign `Origin` is refused
first (the `Origin`/`Host` rules in the security section above); the token is the lock that holds for a request that carries
no `Origin` at all. `OPTIONS` and `GET` need no token. The Bearer management key still works for scripts with no token at
all, and the local management proof (the desktop app, the CLI) is unchanged.

**No-key LAN mode.** When the owner turns the LAN switch on without keys (the 0.1.7 convenience mode), the page needs no
sign-in and the management API stays as open to private LAN addresses as it was; the page says so in a warning. Sessions
do not close that mode.

| route | answer |
|---|---|
| `GET /plinth/v1/admin/session` | `{authenticated, method, csrf_token?, expires_in, login_available, key_required, no_key_lan, management_key_set, ...}` (never a key) |
| `POST /plinth/v1/admin/login` | the session cookie + `{authenticated, csrf_token, expires_in}`; 401 wrong key, 429 limited, 403 not the page's own origin, 503 no key to sign in with |
| `POST /plinth/v1/admin/logout` | forgets the session, clears the cookie |
| `GET /plinth/v1/admin/settings` | the editable settings, secrets masked to `{"set": true\|false}` |
| `POST /plinth/v1/admin/settings` | a validated patch (below); 400 `settings_invalid` with `{"field", "why"}` |
| `GET /plinth/v1/admin/engines` | the engines with their installed builds and the last update check |
| `POST /plinth/v1/admin/engines` | `{"id", "action": "check"\|"update"\|"rollback", "confirm"?}` |
| `GET /plinth/v1/admin/audit?limit=100` | `{entries: [{id, ts, action, model, remote, actor, ok, detail}], count}` |
| `GET /plinth/v1/status` | now also `version`, `gpu` (cards, VRAM used/total, utilisation, RAM), `sessions`, `audit_entries`; `model` carries the engine, context used/max and the speeds |

The dashboard shows the service state, the loaded model and engine, the cards with their memory, context occupancy and
prefill/decode speed, the LAN address and state, the last requests and what changed. The models card lists the library and
loads, switches or stops a model with the engine the person picks (the same rules as `/v1`), with progress and the engine's
error. The settings form edits the library folder (an existing folder; nothing is moved), the engine used for new loads,
the proxy, the model source order with its addresses, the GitHub mirrors, the LAN switch with its port and remote
management, the update mode and address, the interface language, and the write-only secrets (HF token, ModelScope token,
management key). The gateway validates every field before the program sees it (`admin_settings::validate_patch`) and the
program validates again with its own rules; an error names the field and never repeats the value. The audit log records
time, action, model, client address and how the caller was admitted (session, management key, local proof, no-key LAN).

The whole page is worded in zh-CN and en from `web/admin/state.mjs`; `node crates/plinth-engines/tests/admin_state.mjs`
tests the mapping, the settings patch and the checks without a browser, `tests/admin_web.rs` tests the real gateway (login,
rate limit, CSRF, expiry, settings validation, secrets, model switch, audit), and `web/admin/shot.mjs` regenerates the
screenshots in `docs/evidence/admin-web/` (1600 px and 390 px, both languages).

**Network helpers** (`net` module): `lan_ipv4_addresses()` (up adapters with an IPv4 address, real
ones with a default gateway first; Hyper-V, WSL, VPN-like and proxy TUN adapters are marked
`likely_virtual`), `base_urls`, `is_local_address`, `check_firewall(port, program)` (read-only: reads
the Windows Firewall through its COM policy object, which works without administrator rights and
does not depend on the display language; a rule counts when it allows inbound TCP for that port and
any program or ours, or for our program on any port) and `firewall_add_rule_command` /
`firewall_remove_rule_command`, which only **build** the `netsh advfirewall firewall add rule ...`
command (`profile=private remoteip=localsubnet`, optional `program=`). Plinth never runs it; the
desktop shows it and may run it elevated after the user agrees.

**CLI**

```
plinth gateway --listen 0.0.0.0:17870 --backend-port <p> --access-key <key>   # or PLINTH_ACCESS_KEY, or --generate-key
plinth run <model.gguf> --library <dir> --listen 0.0.0.0:17870 --settings <settings.json> --generate-key
   options: --show-key  --require-key  --loopback-exempt  --management-remote [--management-key K]  --max-body-mib N
   (--loopback-exempt keeps the key optional for this PC and also admits the local admin page's own kind of
   management request without the local token: local programs may then change models without a key or sign-in)
plinth metrics live [--interval-ms 1000] [--count N] [--json] [--pid P] [--gpu auto|nvml|nvidia-smi|pdh|off]
plinth metrics history --library <dir> --since 1h [--bucket minute|hour|day] [--resources] [--csv] [--json] [--out FILE]
plinth net [--port 17870] [--json]                                              # LAN addresses + firewall state + the netsh command
```

A non-loopback `--listen` without a key exits with an explanation. `--generate-key` stores a key in the
settings file (default `%APPDATA%\Plinth\settings.json`, `--settings FILE` to choose) only when it has
none, and does not print it; `--show-key` prints it.

## Auto-load, per-model settings, speed test (Item 130)

Everything here is reachable through the gateway, the `/plinth/v1` management API (full route table in the docs of
`routes.rs`), the library API (`manage`, `modelmeta`, `fit`, `bench`, `autoload`) and the CLI.

**Auto-load on request.** `/v1/chat/completions`, `/v1/completions`, `/v1/messages` and `/v1/embeddings` start the
named model when it is not running and its `auto_load` is `allow` (default `deny`, saved per model). A request
matches a model by library id, file stem or the alias of the model's default profile. The gateway checks the fit
first (`fit::check`: estimator with projector and draft/MTP weights, free VRAM and RAM, the PolyStrata RAM floor, a
missing build or a conversion that has not run) and refuses with a code instead of unloading anything. The host runs
one model, so a request for another model is either switched to or refused, never answered by the wrong one (below).
Concurrent requests share one load (single flight). The wait is `timeout_secs` (default 120); after it the request
gets 504 `load_timeout` and the load continues. Idle unload (`idle_unload_minutes`, default 0 = off) stops only models
auto-load started, and only when no request is in flight. Requests from other devices need the access key and also the
`allow_remote` switch (default off), else 403 `remote_auto_load_disabled`; the global `management_remote` setting does not
change that. The decision uses the authorization of the request itself: only a request that passed management
authentication (the management key on a management route; never the access key) carries management rights.
`GET /v1/models` lists the running model plus the models that may auto-load, each with `loaded`.

**Switching models on request (issue #240).** A chat client can only call `/v1`, so it cannot stop one model and start
another itself. When a request names a model that may auto-load while a *different* model runs, the gateway switches:
it stops the running model, loads the named one, then forwards the request to it. It is one operation under the host's
operation lock (one switch at a time, no parallel loads), and the estimate and the plan come before the stop, so a
request that cannot start leaves the running model alone. `switch_on_request` in the auto-load settings (default **on**)
turns the behaviour off; it only ever applies to models whose own `auto_load` is `allow`, so switching is never on where
auto-load itself is off. The switch is bounded in two ways:

* **A request that is in flight is never killed.** When the gateway is serving another request at that moment, the
  answer is `409 switch_busy` with `Retry-After: 5`, immediately (it does not queue and does not wait for the request to
  end). The running model keeps answering.
* **During the switch every other request is refused, not handed to the model that is about to stop.** Any request that
  names a model other than the one loading gets `409 another_model_loading` with `Retry-After: 5`; requests for the model
  that is loading wait for that same load (up to `timeout_secs`) and are then answered by it. A refusal never starts a
  second load, and the request that asked for the switch is the only one that waits.

A switch that fails after the stop leaves a clean state: nothing runs, nothing is locked, the attempt is recorded as
`failed` (`GET /plinth/v1/running`, `GET /plinth/v1/status` → `load`), and the next request may start either model.
`POST /plinth/v1/models/load` and `POST /plinth/v1/stop` keep their meaning: an explicit load replaces whatever runs and is
not bounded by requests in flight, and switching is not multi-model residency - one model runs, before and after.

| Status | `type` | When |
|---|---|---|
| 403 | `remote_auto_load_disabled` | a remote device may not auto-load |
| 409 | `another_model_running` | another model runs and switching is off |
| 409 | `switch_busy` | another request is in flight, so the running model is not stopped (`Retry-After: 5`) |
| 409 | `another_model_loading` | another model is loading for a request (`Retry-After: 5`) |
| 409 | `needs_preparation` | the engine must convert the model first |
| 422 | `estimate_unavailable` | the model file could not be read for the estimate, or no estimate exists for it: a request never starts a model on a guess |
| 503 | `memory_unreadable` | an engine with a fixed RAM floor (PolyStrata) and no free-RAM reading at all, refused by the host; auto-load itself **warns** about an unread free-RAM figure and starts, because an unknown is not a confirmed no |
| 503 | `vram_unreadable` | the start needs the graphics card and this build cannot run on any card of this PC (no card at all, or none of its vendor): a confirmed no, refused. An unread free-video-memory figure or a device list that cannot be matched is instead a warning in `unconfirmed`, and the start goes ahead |
| 503 | `not_enough_vram`, `not_enough_ram`, `ram_floor`, `engine_unavailable` | the resource check says no |
| 504 | `load_timeout` | the model is still loading; the load goes on and the next request finds it ready |
| 500 | `load_failed` | the engine did not start (after a switch, nothing runs then) |

`ram_floor` is also enforced by the host's start itself (`EngineHost::switch_to` and `switch_to_if_idle`), before it
touches the running instance, so the desktop, the management API, auto-load and the CLI all get PolyStrata's
`POLYSTRATA_FREE_RAM_BYTES` (12 000 000 000 bytes) floor. The host reads free RAM again at that moment and goes by the lower of
that and what the caller measured.
| 504 | `load_timeout` | the model is still loading; the load goes on |
| 500 | `load_failed` | the engine did not start |

**The host must be attached.** Auto-load and the new routes work only when `HostManager::attach(&host, factory)` was
called with the app's adapter factory (the CLI's `plinth serve` and `plinth run` call `attach_llama_cpp`).
`EngineHost::running()` returns a `RunInfo` (engine, build, model, options, preset, hardware, origin `manual|auto`).
`switch_to` keeps its signature and counts as `manual`; `switch_to_with(..., LoadOrigin, estimated)` sets the origin and the
estimate's files, and `switch_to_checked` is `switch_to` with them. **An estimate names all its files, including the ones a
launch picks by itself.** A launch reads more than the model's shards: llama.cpp also reads a vision projector paired from the
model's folder (or the saved decision that there is none) and the draft model the launch names - all of it when that draft is a
split GGUF, whose parts the engine's model loader opens. `host::ResolvedInputs` resolves them once - the shards, the companions,
the projector (`Some(path)` or `None`, a decision), every part of the draft model with their total size - with every identity
(`ResolvedInputs::open`: identities first, the model with its headers second), and its `options` are the options the estimate, the
plan and the launch use (the engine is given the first part with `-md`), so nothing re-pairs a projector or re-opens a draft model
after the estimate. Only what the chosen engine reads is resolved: `EngineAdapter::side_inputs` (`SideInputs`) says a launch of
llama.cpp takes a projector and a draft model, Strata's two routes and PolyStrata take the projector (read by
`strata-vision.exe`, written in the run config's `vision` section) and no draft model, and a Basalt pack is converted from the
projector; a side input an engine does not read is not locked and cannot refuse that engine's start. The saved draft model is a reference, not a file: `resolve_launch`
keeps the id from the profile, and `modelmeta::resolve_draft` looks it up only when the engine that will start reads a draft - so a
saved profile whose draft file was removed still fits and starts on a native engine, while llama.cpp keeps the 404 `draft_not_found`
it always had (the fit, the management load and auto-load all resolve it that way, after the engine is chosen). The gateway's
auto-load chooses the engine first, then resolves the model's files for it and estimates (`ResolvedInputs::resolve_with`); the
management load and the CLI's `models run` do the same. A
caller without a record (the desktop's prepare, the update restart) has the Host resolve it under the locks it takes, retrying
while the pairing settles. Under the locks the Host locks every file of the set, checks the journals of every file, compares the
identities (a draft part added, removed or replaced changes the set), and re-runs an automatic projector pairing - a same-name
replacement, a projector that appeared where the estimate saw none, or a different draft model is refused with `plan_input_changed`
instead of being started on the old estimate. The engine's cleanup keeps those locks until its processes are gone. The desktop's
prepare already carries an approved plan identity, which the Host checks the same way.

**Per-model settings** live in `plinth.model.json` next to the model (schema 1, keyed by file name, written
atomically, validated when read; one bad entry does not hide the others): `auto_load`, `mmproj`
(`auto` | `none` | a library file), up to 32 named launch profiles, a default profile, `basalt_down_experts`
(`as_is` | `q5_1` | `q8_0`, the Basalt conversion's choice for a file's Q5_K down experts; absent = `as_is`), and
`basalt_mtp` (`auto` | `off` | `on`: what the Basalt conversion does about the MTP drafter when the GGUF carries a
next-token layer; absent = `auto`, the step on the build it was run on, and a note with the way to ask on the others).
Global settings are in
`<library>/autoload.json`. `modelmeta::resolve_launch` turns a profile (or the default, or plain llama.cpp/Balanced)
into launch options; `POST /models/load` takes `profile` and still lets `engine`, `preset`, `context` and `alias`
override it.

**Vision.** A GGUF with an `mmproj*.gguf` in the same folder uses it (`LaunchOptions.mmproj`: `None` = folder,
`Some(File)` = override, `Some(Off)` = vision off). llama.cpp gets `--mmproj <file>`. Strata's GGUF route and PolyStrata hand
the file to `strata-vision.exe` through the run config's `"vision"` section (`exe`, `mmproj`, `model`, `gpu: false`,
`max_tokens: 300`, `threads`, all of them read by the control server's reader); `strata.exe` is then also given a bare
`--vision` as its last argument, because the control server drops that flag unless the run config has a usable section and the
engine's own `--info --kv` line says `images=1` - so Plinth writes the family build (`qwen4-35b-a3b-ud-q4_k_xl`) as
`model_name` and its own alias in `aliases` - while `strata-poly.exe` is given no image argument at all. A projector that is
gone when the start is carried out refuses the start instead of a quiet text-only one (control 0.1.74.1 ends the whole start
when the `vision` section names a file it cannot open). **Strata's native pack route** (an engine that says it reads pictures: `--features` shows `vision=1`; verified on 0.1.77; NVIDIA) needs
none of that: the engine opens the pack's own picture file itself, `Qwen4-35B-A3B-Vision.strata`, and Plinth passes
`--vision <its absolute path>` (`strata::native_args`). An engine that does not say so (the pinned 0.1.74 accepts `--vision` and reads nothing; its verified-table entry says No) or cannot be asked (Unknown) gets pictures off, with the caps record's own sentence as the reason and the version shown as evidence only; on an AMD card the plan says why pictures stay off (upstream measured the reader pushing experts off an RX 7900
XT); with the file missing the plan names it and the model's repository and starts without pictures - Plinth downloads no
model files beside the model. Which engine does which is one table, `strata::caps_shim`: the Python-side facts are `true` for every build Plinth pins (with the control self-test findings as the reason), and the native picture reader is `native_vision(lib, build) -> Fact`, read from the capability record (`caps`), so no adapter compares a version itself. `Plan.steps` says for every start whether images are on (the reader runs on the CPU or, when the person chose the card, on the GPU) or why they are off. **The Strata GGUF route's reader options (issue #377).** The run config's `"vision"` section takes `gpu` and `max_tokens`, which the control server turns into the reader's own `--gpu` and `--max-tokens` (`serve/server.py::Vision.reader_args`; its `DEFAULT_MAX_TOKENS` is 1024 on the GPU and 300 on the CPU). Plinth writes the CPU reader, 300 image tokens per picture, and every physical core as threads when nothing is set — exactly the start every earlier build made — and the parameter page's `tuning.vision_gpu`/`tuning.vision_max_tokens` change only those two keys. No card number is written (the section has none; a GPU reader that cannot start falls back to the CPU by itself, `strata_control/vision_reader.py::cpu_fallback`, keeping the image limit), `0` is passed as the engine's own "no limit", and the image limit is per picture — never the conversation's context and never turned into a video memory figure. The native pack route reads pictures inside the engine and has no section, so those two fields are not offered for it (the catalog marks them `engine_has_no_option`), and PolyStrata keeps its CPU section unchanged. The engine saying yes is not enough on this route: Strata's control server (0.1.77) drops `--vision` unless the run config's `model_name` is one of its own family names and the control sees an engine of 0.1.75 or newer in its component folder. So the native run config carries `model_name` = the control's name for the pack (`qwen4-35b-a3b-compact`; asked from the control's `build_of_file`, else Plinth's own name for the one pinned pack, else the build word at the start of a renamed `Qwen4-35B-A3B-...` file name when the control reads that name as one of its builds; the person's alias is asked first and a control that keeps `--vision` for it needs no rewrite) with Plinth's alias in `aliases`, and the child's environment has `STRATA_COMPONENTS_DIR` set to a folder Plinth owns, `<library>/derived/strata-components/<build folder>/components` (`strata::components`). The folder holds one hard link: the build's own `engine-component.json` under `shapes/q4_lite/engine/<version>/`; no exe, so the control cannot start another engine, and the run config's `exe` is the build's. The control reads that manifest and writes nothing there. It is made only for a start that reads pictures; the GGUF route gets none of this. The new fact `NativeVisionKeptByControl` (`caps`, from the control, per model, kept in the record) is the control's own `extra_args` run on the config Plinth will write; pictures are on only when `NativeVision` and `NativeVisionKeptByControl` both say yes, and the plan names the side that said no (or unknown, which is off and never a refusal). A Basalt pack is
another matter: the engine reads pictures from the pack's own `vision/mmproj` section, so the projector is a *converter* input
(`convert.py --mmproj <file>` instead of `--no-vision`) and its content is part of the pack's identity (the `vision:projector`
source, so a pack converted with the tower is another pack: about the projector's size bigger, and a pack converted before is
converted again); the run config's model entry then carries `"vision": "dynamic"` (the engine's own encoder, no sidecar program)
and without a projector no `vision` key is written at all. The projector has to be in the library already - Plinth does not
download `mmproj-BF16.gguf` yet, so a Basalt user adds the file next to the GGUF files or chooses it as the model's projector.
Draft model and MTP
(`LaunchOptions.draft_model`, `.mtp`) become `-md`, `-ngld 99`, `--spec-type draft-simple|draft-mtp`. The flags were
checked to parse with llama-server b12971; they were not run with a real draft model.

**Estimator.** `plinth_hub::estimate` takes `ExtraModel` (mmproj, draft, MTP) and reports them in `Plan.extras`. The
reader engines' projector is not an `ExtraModel`: `strata-vision.exe` holds it on the CPU, so the fit names its RAM in a note
and the model's video-memory figures do not move. When the Strata GGUF route puts the reader on the card (issue #377), its
video memory is the reader's own as well: the fit says so in a note and still counts none of it (the estimate is a hint, not a
refusal), exactly as the CPU case names the projector's RAM without adding it to the model. The
caller sets the whole parameter set from the launch the adapter resolved, in one place (`fit::launch_overhead`):
`Estimator::flash_attention` and `Estimator::ubatch` come from `-fa` and `-ub` for llama.cpp, and for the Strata family
the Strata overhead table comes with the micro-batch that table is the conservative value for (512), or with the
`--prefill` a person set (Strata's chunk). The table and its micro-batch are set together (`Estimator::for_engine`), so
no estimate can mix llama.cpp's 256 with the Strata table; the fit question and the start describe the same buffers, and
the calibration bounds are otherwise unchanged. `fit::POLYSTRATA_FREE_RAM_BYTES` repeats the constant in the desktop
(`plinth-desktop/src/real/qeng.rs`); the desktop can re-export this one.

**Interrupted requests.** Before this work the log guard already wrote a record with `client_aborted` when the client
left, with tokens estimated from the prompt and the streamed text, but the record had no result, a cancel before the
upstream answered kept status 0, and a mid-stream upstream error kept status 200 and was not counted as an error.
Now `RequestRecord.result` is `ok`, `cancelled` or `error` (old files read as `ok`); a cancel is status 499 and keeps its
token estimates; a break after the headers is an `error` with estimates and no speeds. `RequestBucket.cancelled`
counts cancels apart from `errors`; the CSV exports have a `result` column (requests) and a `cancelled` column (buckets).

**Speed test.** `POST /plinth/v1/bench` runs on the running model: prompts of about 512 and 2048 tokens (sized by two
warm-up requests), 128 generated tokens, temperature 0, `cache_prompt` off, one test at a time, cancelable. A case
that does not fit the context is skipped with an error. It reports prefill tok/s, decode tok/s and time to first token
per case (`speed_source` is `engine` when the engine sent timings, else `measured`) and a summary (prefill from the
longest case, decode averaged, first token from the shortest). Completed runs are appended to
`<library>/metrics/benchmarks.jsonl` with engine, build, model, options, preset, origin and a hardware summary.

**CLI.** `plinth serve` (gateway and management API, no model, auto-load on), `plinth models list|auto-load|vision|
projectors|profile list|save|delete|default|fit`, `plinth autoload show|set`, `plinth bench run|results`.
## Live decode speed, loading progress, `Gateway::rebind`

**Live decode speed.** While a request runs, the gateway reads the engine's stream as it passes and keeps what it has
seen. `MetricsService::live_requests()` (also `GET /plinth/v1/metrics/live`, and `ModelStatus.live` in every
sample and `metrics://state` payload) lists each running request as a `LiveRequest`: `phase` (`waiting` until the first
text arrives, then `generating`), `output_tokens` so far, `ttft_ms`, `prompt_tokens` (the engine's count, else an estimate
with `prompt_tokens_estimated`) and `decode_tps`, the speed over the last two seconds (`speed_source` is `chunks`:
one text chunk is about one token, which holds for llama.cpp without speculative decoding; the value is `null` until
a tenth of a second of text is behind it). `ModelStatus.live_decode_tps` is the speed of the newest generating request.
The finished request's record still carries the engine's own figures. A non-streamed answer has no live speed (`waiting`
until it ends). Measured on llama.cpp b12971 with a 350M model: the live speed read 661 tok/s, the record's engine
timing 660.7 tok/s. Poll `live_requests()` or the route every 250 to 500 ms; the 1 Hz samples carry it too.

**Loading progress.** llama-server b12971 prints no percentage while it reads the weights (checked at the default
verbosity and at `-lv 4`: only milestone lines). `ModelStatus` therefore carries an estimate for llama.cpp, and says so:
`loading_progress` (0 to 0.99), `loading_progress_source` (`estimate`, or `log` when an engine does print a percentage),
`loading_stage` (`starting`, `loading_weights`, `warming_up`, `finishing`, read from the log's milestone lines) and
`loading_expected_ms`. The estimate is the time since the launch against the expected load time, kept inside the range
of the stage the log has reached (0 to 5%, 5 to 85%, 85 to 95%, 95 to 99%); a slow load stays in its stage until the log
moves on. The expected time is the median of the last three loads of the same file (`<library>/metrics/loads.jsonl`,
written when a model gets ready), else the median read speed of earlier loads of this engine applied to the file size,
else 800 MB/s, never below 1.5 s. The host passes the file with `MetricsService::set_load_hint` right before it launches
(`EngineHost::switch_to` does this). Without a hint the expected time is 4 s. Other engines show `null` unless their log
has a percentage. First real load of the 222 MB test model took 760 ms; the bar went 2% to 46% and then the model was ready.

**`Gateway::rebind(listen, security)`.** Moves the gateway to another listen address together with its security settings,
without touching the engine process, so turning remote access on or off does not stop the model:

```rust
let addr = host.gateway.rebind("0.0.0.0:17870".parse()?, SecurityConfig::remote_with_key(key)).await?; // on
let addr = host.gateway.rebind("127.0.0.1:17870".parse()?, SecurityConfig::default()).await?;            // off
```

The rules of `Gateway::start` apply (loopback, or remote mode with a key and an address of this PC); on any error nothing
changes. A stricter setting (remote on) takes effect before the wider address accepts connections. Requests being answered
finish on their open connection; the old port stops accepting at once. A port 0 gives a new free port (the returned
address says which). When only the address part changes (`127.0.0.1:P` to `0.0.0.0:P`), the old listener closes first
(Windows refuses two listeners on one port) and is bound again if the new bind fails. `Gateway::addr()` and the
`listen` field of `GET /plinth/v1/status` show the new address afterwards. `Gateway::set_security` still refuses to switch
remote mode off while the listener is not loopback; use `rebind` for that. Clients that connected to the old address
have to reconnect (the desktop's own address is `host.gateway.addr()`).
## Qwen4 engines (Strata, PolyStrata, Basalt)

**Scope.** All three were proven with one model on one PC: Qwen4-35B-A3B from SC117 (UD-Q4_K_XL GGUF
shards, or the Strata Compact pack with the PLE-Q4 table), RTX 5070 Ti 16 GB, 32 GB RAM, driver 580+.
`probe_support` starts with that sentence for every engine. It is a warning, not a gate: `probe_model`
puts the model-scope warning in `Support::warnings`, the plan puts it in `PrepPlan::warnings`, the CLI
prints it on stderr and in `--json` (a `warnings` field), and the user may start anyway. The warning is
by GGUF header (`architecture == "qwen4exp"`) and exact file sizes; the SHA-256 values are pinned in
`qwen4.rs` and used for stamps, not re-hashed on every start (36 GB). A file an engine cannot read at
all (a `.strata` pack given to a GGUF route, a native pack without its PLE table or tokenizer files) is
still refused, and the message names the file.

| Engine | Route | Command | Build accepted when |
|---|---|---|---|
| Strata native | `.strata` pack + PLE-Q4 GGUF | `python server.py --engine strata --config <run>/strata-run.json ...` launching `strata-q4-lite.exe` | both exes match the hashes in `engine-component.json` |
| Strata GGUF | the two shards, via derived trunk/pack/profile | same, launching `strata.exe` | same build |
| PolyStrata | the two shards read directly | same control server (the PolyStrata fork), launching `strata-poly.exe` | exe size and SHA-256 pinned, `BUILD.json` CUDA 13, three CUDA DLLs, `server.py` names `strata-poly` |
| Basalt | `.basalt` pack | `basalt.exe serve --config <run>/basalt_config.json` | `BUILD-RECEIPT.json` says v0.6.2 / commit 5772b8e8 and `basalt.exe` equals the receipt and the pin |

The flags are the prototype's verified ones **as settings, not as constants** (`control::EngineTuning`;
see the tests in each module): Strata native `--device 0 --kv <cache> --vram-reserve <reserve> --max-ctx N`;
Strata GGUF `--gpu 0 --kv <cache> --vram-reserve-mib <reserve> --pool-workers <0> --prefill <256>
--ple-io direct --ram-keep-gib <free RAM less the OS room> --mmap-experts --conversation-cache-mib <0>
--max-context N`; PolyStrata `--threads <all physical cores> --vram-reserve-mib <reserve> --kv <cache>
--conversation-cache-mib 0 --max-context N`; Basalt `kv fp16, mmap-experts, expert-cache auto, max-context N` (no resident budget: the engine sizes it). A v0.6.2 config keeps `parallel: 1`; v0.7.0 and later write no request-slot key, so the engine's own default applies (v0.7.1: the model's most, up to 64; v0.7.2 and later: 1). `max-running` is written only when the person sets Requests at once (1..64): one instance's concurrent slots, never the number of model instances, and Plinth never guesses a number or video memory from it. The reserved video memory is 512 MiB unless set; `--ram-keep-gib` is the free
RAM less the larger of 3 GiB and 15 % of the installed RAM, never below 1 GiB (8 GiB when free RAM cannot
be read); `--threads` is every physical core; the conversation cache stays off unless set, because nothing
documents it for this build on Windows. Basalt takes none of these: it works its own out. The context of a
Strata or PolyStrata start is the verified 1536 tokens **as a floor**, raised to the longest context that
fits the free video memory after the model's own bytes and the reserve (and a quarter of the free RAM for
the cache), capped at the model's training length; `low_vram` stays at 1024. Support is never
`Recommended`: `Works` for Strata and PolyStrata, `Limited` for Basalt.

**Acceleration defaults follow the engine (issue #135, owner's rule of 2026-12-10).** A setting that only
makes a start faster or slower is not Plinth's to decide, for the engine or for the person. Where the engine
has a default, Plinth passes nothing and the engine keeps it; where Plinth must choose (it has to size
something, or the engine documents no default), it chooses the favourable value and says why beside it. What
the audit found, with the source of each engine default in the pinned trees:

| Knob | Engine's own default | This build |
|---|---|---|
| Speculative decoding, PolyStrata `"drafting"` | `auto` — the model's own MTP layer where the file has it (`terminal/strata_control/drafting.py`, `DEFAULT_MODE = "auto"`; `docs/models/qwen4.md`) | `auto` unless a person chooses `mtp` or `off`; only an explicit `off` writes the word that becomes `--no-draft` |
| Draft layer, Strata routes | on, unless the run config says `"mtp": false` | `false` for the Strata GGUF route, whose `trunk40.gguf` has no `blk.40` to draft with (`qwen4_split_gguf.py` cuts it), and for the native pack, which carries no drafter |
| Flash Attention, llama.cpp `-fa` | the build's own choice for the card | nothing unless set (`-fa on`/`off` only for a choice) |
| KV type, `--kv` / `-ctk -ctv` | PolyStrata `fp16` (`docs/Q8_KV.md`), Strata `int8` (`docs/DETAILS.md`), llama.cpp `f16` | each engine's own word, or the person's |
| Batch and micro-batch, `-b`/`-ub` | llama.cpp 2048/512 | Plinth's estimate, which the launch and the memory plan share; a person's `batch` wins |
| Expert cache | `auto` (`docs/DETAILS.md`) | `auto` on both routes (never an explicit count unless set) |
| Experts mapped (`--mmap-experts`, Basalt `mmap-experts`) | Basalt's own choice | Strata GGUF `--mmap-experts` (the route's verified command) unless a person turns it off: the parameter page offers on, off and Plinth's default (on), and **off is the flag absent** — the engine then loads every expert into RAM, which its own control words as the other side of the mapping (`serve/server_parts/engines.py::experts_loading_words`: "otherwise all of them go into RAM"). Basalt `mmap-experts: true` (measured good), PolyStrata: no flag (it maps the model in place) |
| Threads (`--threads`, `-t`, `--pool-workers`) | PolyStrata 70 % of the usable CPUs (`docs/BACKENDS.md`) | every physical core, measured faster than every logical CPU (`docs/RADEON_PRO_5500M.md`); `--pool-workers 0` unless set |
| Conversation cache (`--conversation-cache-mib`) | `0` — off (`docs/bench-results/2026-10-02-community-rtx-5090-iq3s/README.md`, `src/program/generate.cpp`) | `0`, as the verified run; a person's value wins |
| Prompt chunk (`--prefill`) and draft depth (`--spec`) | `--prefill auto`, `--spec 4` (`docs/DETAILS.md`) | the Strata GGUF route's verified `--prefill 256 --spec 2` (left as the run that was measured; a change needs its own measured start) |

**Several graphics cards: three sets, one source of truth.** A launch has a **requested** set (the person's `Devices` choice —
`auto`, `cpu` or card numbers — or `auto` by default: every card that suits the build), a **supported** set (what the engine
build's own `--help`/config actually allows, `multigpu::policy`) and an **effective** set (the cards that will really run,
`gpuplan::GpuPlan`). Every figure a launch depends on — the Strata `--max-ctx`, the llama.cpp context ladder and offload, the
estimate the fit check compares, the plan's note — is computed from the **effective** set, never from the requested one:

* a build that documents a device list is given it: llama.cpp's `-dev, --device <dev1,dev2,..>`, Strata GGUF's `--gpu LIST`
  ("comma-separated nvidia-smi/PCI indices"), the Go route's `--layer-split auto --split-device 0,1`, or `--tensor-split`
  weighted by each card's memory — in the form the help shows;
* a build whose help documents a list of cards and **nothing that spreads the model** is asked the one question its help cannot
  answer: Strata's real `0.1.77` GGUF engine accepts `--layer-split auto` and never prints the flag, and a launch with `--gpu 0,1`
  alone loaded on card 0 (its log named GPU 0 and card 1 stayed idle). `multigpu::read_split_in` runs `strata.exe --serve
  --layer-split bogus` — the smallest set that reaches the split parser, with no model, no profile and no server — and reads the
  grammar line it prints (which lists `auto`) as a yes and `unknown argument: --layer-split` as a no. The answer is cached per build
  beside the help answer (`plinth-gpu-split-<exe>.json`), so a start asks once and a preview reads it. A yes spreads the request's
  cards with `--layer-split auto`, names them in `--gpu`, and binds them with `CUDA_VISIBLE_DEVICES`/`CUDA_DEVICE_ORDER=PCI_BUS_ID`
  (a strict subset of three or more is exactly the bound set), so the context and the estimate are the cards' and not one card's;
  a no, an answer about another flag, or a build that could not be asked keeps the honest one-card launch;
* a route that takes one card (the native `.strata` route's `--device`, Basalt's config `"gpu"`) is started on the **best** card
  of the request (architecture/compute, free video memory, backend compatibility, probe order last) and the note says which card
  runs and which stay idle;
* an engine that documents no device flag at all (PolyStrata takes no device list: its `--layer-split auto` spreads over every
  CUDA device the process sees) is either given that documented spread — when the whole suitable set was asked for — or started
  on one card, and a build that picks its own cards silently leaves the video-memory figure **unknown**, said in the report,
  never the requested set's sum;
* the person's own extra arguments that name the cards win over Plinth's, which step back (and the plan says so); a conflict
  (`--gpu` beside a generated `--split-device`, or a spread of the person's own) is flagged, not doubled.

**Strata's run config carries the cards too.** A two-card Strata GGUF start writes the owner's own run-config keys as well as the
engine's flags: `"gpu": [0,1]` and `"layer_split": "auto"` in `strata-run.json` (the control server sets
`CUDA_DEVICE_ORDER`/`CUDA_VISIBLE_DEVICES` from `gpu` and adds `--layer-split auto` only when the arguments do not already carry it).
The arguments and the keys name one launch, and a one-card start writes neither key, so an older control sees the file it always has.

A `--help` that mentions devices, ids or a list without showing the form is **unclear**, and Plinth does not read it as a
multi-GPU yes. One card that does not report its free memory leaves the set's figure unknown rather than half-known, and a start
is never refused for an estimate Plinth could not read: a refusal is for a confirmed no (no card of the build's vendor, a real
reading that is too low, a model the engine cannot read). `fit::FitReport` carries the three sets (`gpus`) and the warnings
(`unconfirmed`) so the CLI, the API and the desktop show the same thing.

**Hardware gates.** NVIDIA, driver 580 or later; that is a refusal (the build cannot run). Video memory
12000 MiB (Strata, PolyStrata) or 15000 MiB (Basalt) and, for PolyStrata, the 30 GB of RAM the verified run
had, are **warnings**: the free-memory check at start and the engine decide, and the reasons keep the
verified numbers. Basalt only compute capability 12.x (the build is compiled for sm_120).

**Builds.** `import` hardlinks the engine folder into `<library>/engines/<engine>/<version>-cuda13/`
and writes `engine.json`. The Python interpreter (a venv cannot be moved by linking) and the control
server tree are recorded as absolute paths in `components` and used where they are; the CUDA runtime
folder and the Basalt converter folder are hardlinked. If a hardlink fails (other drive) `import`
returns an error; nothing is copied. `install` downloads and unpacks what each engine needs from pinned
URLs (next section); Basalt's own `basalt.exe` is the one file with no download.

**Derived artifacts.** `<library>/derived/<engine>/<kind>-<fingerprint[..16]>/` with a
`plinth-core` `build_stamp.json`. The stamp inputs are: source shard hashes (`weights:shard-N`), the
tools or converter files (`tool:*`, `converter:*`), the engine/control version, and the flags. The
adapters look the folder up from today's inputs; changed inputs find no folder.
`plinth engine adopt` brings a prototype folder in without reconverting: it builds the *recorded*
identity from `ready.json` and the *current* identity from today's files and refuses (naming every
difference) unless they are equal; a shard hash from the record is accepted only if the size and the
published hash match and the record is newer than the file, otherwise the shard is re-hashed; output
files are checked against the recorded sizes and SHA-256; the files are hardlinked and the stamp is
written last, then checked as fresh. A missing or stale artifact is converted by `prepare` (next
section), into the same folder. The Strata native tokenizer (the four JSON/Jinja files through
Strata's own `extract_hf`, a few seconds) is cached and stamped the same way.

**The native NVFP4 pack is a model of its own.** `basalt/native_pack.rs` pins it:
`SC117/Qwen4-35B-A3B-abliterated-Basalt` / `Qwen4-35B-A3B-abliterated-NVFP4.basalt`, 34,384,266,513 bytes,
SHA-256 `75c5399d…36edf` (`NATIVE`; the GGUF notice's `NATIVE_PACK` reads the same constants, so the link and the
fetched file cannot disagree). The previous published digest `e61ae948…a057` (before the 2026-12-08 MTP-only
re-upload, same name and size) is also accepted as this model, so a copy already in a library is not re-downloaded;
`75c5399d…36edf` stays the download target. Plinth never substitutes it for a model the user selected: a GGUF on Basalt is always that
file's own conversion (with the compatibility notice), and the prepare page offers this pack next to it as a separate model,
named "SC117 Qwen4-35B-A3B abliterated, native Basalt pack". The offer says whether the selected GGUF is proven by the
pinned SC117 digests on record to be the same weights (then it may call it the same model in Basalt's native format), and
otherwise says plainly that it is another model (SC117's abliterated weights), not a faster copy. Choosing the pack
explicitly adds it to the model library at
`<library>/models/SC117/Qwen4-35B-A3B-abliterated-Basalt/main/<file>` (a hardlink to
`<library>/official/basalt/<file>`, with its own digest record) and starts it like any model: the adapter plans it as
it is, the approval covers the pack's content, and a replaced pack is refused with `plan_input_changed`, never converted.
A `.basalt` is never parsed as a GGUF: `ModelFiles::open` builds it with the pack's own facts for the gateway, the model
list and the fit question; the recommendation order only offers it to Basalt (on an RTX 50), and a fit question for it on
llama.cpp says it needs Basalt instead of answering about a GGUF. `plinth run x.basalt` picks Basalt, and
`--engine llama_cpp` on it is a usage error.
When the library holds the official base pack (`jesdga/Qwen4-35B-A3B-Basalt` / `Qwen4-35B-A3B-NVFP4.basalt`,
SHA-256 `09bc931b…07c0`) the offer's plan uses the 4.17 GB `BPDELTA1` patch instead of the 34.4 GB download: the
applier is pure Rust and streaming, reads the source read-only, checks the header, the source length, the source and output
hashes, the record order and bounds (each record names a span of the base and carries the bytes that replace it) and that
no byte follows the last record, writes `<name>.partial` while hashing both sides, and renames it only when the output is
the pinned SHA-256; the base stays as it was and the downloaded patch is deleted after. Under `PLINTH_MAX_NEW_BYTES` both
routes count against the library's ledger: the download is charged as it is written and recorded on the file it lands on,
the patch is given back as soon as Plinth deletes it, and the applier's output is charged on `<name>.partial` with the
record moved to the final name by the rename, so deleting the pack gives its bytes back once. Both routes are approved plans
with exact download and write bytes, the target disk and its free space; the offer shows the measured line
(235.7 / 337.8 / 200.7 tok/s decode, 9,603 tok/s prefill, 16.9 GiB experts, RTX 50 / sm_120) and the CLI is
`plinth engine get-pack [basalt]` (`--dry-run` writes nothing; `--patch` and `--base` take local files for an
offline apply, the base is still checked against its published SHA-256). A GGUF converted to a pack remains the
compatibility route, and its notice says so.

**The `BPDELTA1` applier is shared.** The header and record parsing and the streaming applier live in `bpdelta.rs`; the native
pack and the MTP upgrade of a GGUF shard (`mtp.rs`, next paragraph) both use it, and the native pack re-exports the names it
always had, so its behaviour and tests are unchanged. Nothing is written for a malformed patch, the output is written to
`<name>.partial` and hashed while it is written, and it is renamed only when the output is the expected SHA-256.

**An old GGUF shard gets its new MTP weights from a small patch (item 112).** Official `Qwen/Qwen4-35B-A3B` changed its MTP
weights on 2026-12-07 (commit `e45bb952`): only `mtp.*` / `blk.40.*` changed, the L0-L39 weights and the file size are
byte-identical. `mtp.rs` pins one entry per tier (repository, revision, shard 1 path and size, old and new SHA-256, patch path,
size and SHA-256) in [`TIERS`], which holds Gemini酱's 11 verified tiers (2026-12-08: 9 of `...-UD-GGUF` at HEAD
`adc42b50…` and 2 of `...-GSQ-RCO-GGUF` at HEAD `4c39dde1…`): shards of 12.95-40.53 GB and patches of 0.49-1.72 GB, and the
sizes a plan, the CLI and the app show come from that table, never from prose. Detection is cheap first: a file is a candidate
only when its name and size match a tier's shard 1, and it is the old shard only when Plinth's recorded SHA-256 for that version
of the file is the old one (the new one means up to date; anything else is not ours and is never offered a patch). A candidate
without a valid record is read once (`hash mtp shard`, cancellable, with progress, recorded by path, size and modification
time) - never a library-wide sweep. The library-wide search itself (`plinth models mtp-check` without a model) reads each model
folder through `plinth_runtime::library::folder_files`, so a model imported from another volume - its folder holds the manifest and
`plinth.import.json`, and the shard stays on the disk the user keeps it on - is found where its bytes are, and a referenced file whose
source is gone is skipped. That file is what a plan and an upgrade are given, so the journal, the temporary copy and the free-space
reading are all beside those bytes, on their own volume. A start and an upgrade, recovery or same-name download replacement exclude each other through
the per-file lock protocol of `plinth_runtime::filelock`: a lock file named after the file's identity (volume serial number and
file index on Windows, device and inode elsewhere) in the user's local app-data folder (`%LOCALAPPDATA%\Plinth\locks` through the
shell's known-folder API, the platform's local data folder elsewhere), so the same file through another library, another path or a
hard link has one lock. A start holds it shared from before its plan, and the supervisor's cleanup task keeps it until the
*whole job* the engine ran in is accounted empty by the kernel - not merely until the root process was asked to stop - so a
maintenance job cannot take the file while a dying engine or a helper it started still reads it; an upgrade or recovery holds it
exclusive from before the plan check and the download to the commit or the rollback, and the lock is a file, so the app and a CLI in
another process see each other. The safe route replaces the directory entry (a new file, a new identity): the exclusive lock is the one
of the file the path names when the upgrade starts and is held across the replace, and a start that opened the old identity keeps
blocking maintenance of that path until it exits, because maintenance must take that old identity's lock first. Taking a lock
checks, after locking, that the path still names the locked file (a replace in between is retried on the new identity), every route
checks that the handle it writes through has the locked identity, and the safe route locks the temporary file's identity before the
replace so the new file is protected from the moment it is created as the replacement until its digest is recorded. A download that
finds a same-name entry with another content replaces it through the same protocol (it holds the entry's exclusive lock across the
replace and locks the new file before the rename, refusing while an engine holds the model), so no download can switch the identity
under a start that already holds it. Lock files are tiny and reused; the first lock of a process sweeps the folder once and removes a
lock file only after taking its exclusive lock itself, so a held lock is never deleted and a release never deletes one either (see
`plinth-runtime`'s README, "Model file locks"). The upgrade also refuses while another program has the file
open (a running engine keeps it open; the desktop also refuses while its own instance runs it), downloads the patch through the
library's resumable downloader (charged to `PLINTH_MAX_NEW_BYTES`), checks the patch's SHA-256 and the `BPDELTA1` header
against the pinned old/new hashes, and then applies it in one of two ways. **Safe** (default): the patched file is written
beside the original, verified, and the original is replaced in one `MoveFileExW` with replace-existing, so a failure leaves the
original untouched. **In place** (only when a second copy does not fit, the file is not shared, and only when asked for): the
whole transaction holds the file with a handle that on Windows shares nothing, so no engine can open it while it runs - the
in-use check is the handle, not a window before a later open. The link count is read from that held handle (not from the path)
right before the journal is written and again just before the first byte goes into the model, so a file that became a hard link
after the plan, or was replaced by a shared one, is refused with the safe-route hint before anything is written. A file with
more than one hard link (a model the downloader materialised from the content store) is refused: patching it in place would
change the store's blob and every other link, so only the safe route may modify it (it replaces this path's entry; the blob and
the other links keep the old bytes and nothing is freed until they are deleted), and the plan says why. The original bytes of
every patched range are written to `<file>.mtp-journal.tmp` (the header, each range's 16 bytes and its payload are all charged
to the ledger, and a budget or ledger error fails the step), fsynced, and only then renamed to `<file>.mtp-journal`: a crash
before the rename leaves an unpublished `.tmp`, which is deleted with its charge given back and is never replayed. Then the
ranges are patched in place while the result is hashed; a failure restores from the journal at once, with a sink that cannot be
cancelled, so a cancelled upgrade still ends with a whole file. A rollback that cannot finish returns `Error::NeedsRecovery`
with the journal kept (the app reports that instead of "the original was untouched", and a start of the model is refused while
the journal exists). A replay (`recover`) is bound to a pinned tier (its old and new hashes) and to this file's size, validates
the whole journal (magic, version, ascending non-overlapping ranges inside the file, no truncated or trailing bytes), and hashes
the file as it would be after the replay - the journal's bytes standing in for the ranges - before writing one byte: a file that
would not come out as the journal's source is left untouched and the journal is kept. The parse, the dry-run hash and the replay
all read one read-only journal handle opened once (on Windows sharing reads only, so nobody can replace, delete or rename it
until the restored file is verified; the handle is dropped before the delete), and a replay whose target is now a shared file - a
re-downloaded new shard materialised from the store - is refused as "not applicable": the file is left untouched and the
journal is kept, with a message saying it can be deleted once the person confirms. A used journal that cannot be deleted is
renamed to `<file>.mtp-journal.done` and its ledger record moves with it, so the next recovery's delete gives the bytes back
exactly once. `pending_journals` returns the model paths to recover, and it (and so `recover_all`) only looks below
`<library>/models`: a journal exists only beside a model file, because only a model file is patched, and the library's other
folders are never walked. An upgrade or recovery of a file holds one in-process job, and every start (a person's, the
management API's, the gateway's auto-load) is refused while a job runs or a journal waits (`start_refusal`, called from
`EngineHost`). The new digest is recorded (`Origin::Patch`), the patch file is deleted and its ledger charge given back. The CLI
is `plinth models mtp-check [M] [--hash]` (read-only) and `plinth models mtp-upgrade M [--in-place]` (a plan without `--yes`,
the upgrade with it).

**No Basalt gate.** `BasaltAdapter::new(...)` plans and runs like the others; the old `--experimental`
flag is still accepted and ignored, so scripts and recorded commands keep working. The official v0.7.1
release (the pinned one) loads this model from a pack Plinth converts for it with steps of its own: the
trunk adapter (`basalt/trunk_adapter.py`, hides the file's next-token layer), the requantize step
(`basalt/requant.rs`, re-encodes every down-expert tensor whose ggml type the device-planned MoE tail of
v0.7.x does not read (`DM_D_FMTS`: IQ4_NL, Q2_0, NVFP4, Q5_1, Q5_0, Q8_0) into a type it does, decided per
tensor from the GGUF header: the SC117 file's 24 Q6_K downs of layers 16 to 39 as Q8_0 — the engine's start
check refuses them otherwise — and the 16 Q5_K downs of layers 0 to 15 as the model's setting says, into a
side file that the adapter shows to the unchanged `convert.py`; the file is deleted after the checks) and the MTP
drafter step. A file whose layer count or expert types a build is known to refuse is converted anyway
with a warning; the engine decides at start. Basalt is not built from source.

**The MTP drafter: the person's choice on the builds Plinth has not measured.** The step was run and its pack loaded on
v0.7.1 only. v0.7.2 and v0.7.3 take the same converter options (`--mtp-source`, `--draft-vocab`) and write the same
`mtp/*` sections (the audit found no option or section removed or renamed), so an explicit `"basalt_mtp": "on"` in the
model's `plinth.model.json` runs the step on them too: the plan says which build was measured, and before the step the
installed converter's own `convert.py`/`model_sections.py` are read for those options, sections and widths — a converter
that does not show them stops the run before anything is converted, instead of a pack that quietly lacks the drafter.
`"off"` never makes one, and the plan says the person asked for that. `auto` (absent) keeps Plinth's default: the step on
v0.7.1, and on v0.7.2/v0.7.3 a note that names the build, says no load was measured there, and shows the setting that asks
for it. A native `.basalt` pack is used as it is: it carries whatever drafter its publisher put in it, and the setting
changes only a GGUF conversion (the plan says so when it is set for a native pack).

**What happens to the Q5_K downs: the model's choice, left as they are by default.** The Q6_K downs have no
choice: the engine refuses them at start, so they are always Q8_0. The Q5_K downs only switch the
device-planned MoE tail on, and turning it on was measured slower on this PC, so the default
(`requant::DEFAULT_DOWN_CHOICE` = `AsIs`) leaves them exactly as before this step existed: the pack stays
38.7 GB and the engine runs its host-planned tail for those 16 layers. A model that wants the tail puts
`"basalt_down_experts": "q5_1"` or `"q8_0"` in its own `plinth.model.json` (next to its GGUF, schema 1;
`ModelMeta::basalt_down_experts`), which converts it into another pack (the choice is part of the pack
identity). Both encoders are implemented and bit-exact against ggml's `quantize_row_q8_0_ref` and
`quantize_row_q5_1_ref`; on the real L0-L15 tensors Q5_1 adds 2.6333 % relative RMS error against Q8_0's
0.5567 % (4.64 times) for 0.27 GB of pack instead of 1.61 GB. Q8_0 down next to Q4_K, Q5_K or Q6_K gate/up is
a pair the kernels cover (`DM_PAIRS`); a Q5_K gate/up has no Q5_1 pair, so such a layer gets Q8_0 even with
`q5_1`. The measured pack sizes, both benchmarks and the tail's log line are in
`docs/evidence/basalt-official-vs-ours` ("Round 8").

## Install, prepare and the Basalt RAM budget

**Install.** `plinth engine install --engine strata|polystrata|basalt [--dry-run] [--only <part>]`
(`llama_cpp` is unchanged). `--dry-run` lists every file with its pinned size, then asks each URL
(mirror and official) for its size with HEAD (a one-byte range request when HEAD gives none) and says
whether it equals the pin; nothing is downloaded. Every file is pinned by URL, size and SHA-256
(`assets.rs`) and goes through the `plinth-runtime` downloader (`Downloader::download_asset`: resume,
chunks, SHA-256 check, quarantine on mismatch). Mirror order is the prototype's: `gh-proxy.com`
first for `github.com` URLs, then the official URL; NVIDIA, codeload and raw.githubusercontent URLs
are official only. `PLINTH_NO_MIRROR=1` drops the mirror. A hash mismatch from a mirror is retried
once from the official URL. No uv is needed: the pinned Strata Control zip (63 MB) carries an
embedded CPython 3.12 with numpy and the converter scripts, and that one interpreter serves Strata,
PolyStrata and the Basalt converter.

Parts land in `<library>/components/<id>/` (shared by every build that needs them, receipt
`component.json` written last, unpacked into `<id>.partial` and renamed) or in
`<library>/engines/<engine>/<version>-cuda13/` (the engine archive):

| Part (`--only`) | What | Size |
|---|---|---|
| `strata-control` | Python 3.12, `serve/`, `tools/`, the pinned `make_profile.py` | 63 MB |
| `engine` | `strata.exe`, `strata-q4-lite.exe` (Strata CUDA 13) or `strata-poly.exe` | 590 MB / 90 MB |
| `polystrata-control` | PolyStrata control server source at commit 461eeedf | 57 MB |
| `polystrata-cuda` | cudart 13.0.96, cuBLAS 13.1.0.3 | 406 MB |
| `basalt-source` | Basalt `serve/`, `tools/`, converter at commit 5772b8e8 | 9 MB |
| `basalt-cuda` | cudart 13.2.51, cuBLAS 13.3.0.5 | 390 MB |

The Strata CUDA 12 build is pinned in `assets.rs` but not offered: the adapter is verified with
CUDA 13 only. **Basalt's `basalt.exe` v0.6.2 cannot be downloaded.** It is built from PR #1258 head
5772b8e8 with MSVC and CUDA 13.2; no release carries it (the official v0.7.1 loads the model from a pack of its own). `install` for
Basalt installs the other parts and then returns `Unsupported` with `install::BASALT_EXE_NOTE`; the
build comes from `plinth engine import` (size 207,360,512, SHA-256 0604d8dc...54e2c7 are checked).
Hosting the exe, or a from-source build step, is open.

Some servers do not state a size or ignore `Range` (GitHub source archives from codeload). The
dry-run then says "reachable; the pin is checked after the download" and the downloader fetches the
file as one request; such a download cannot resume, so a failed one is removed and restarts.

**Prepare.** `plinth engine prepare <gguf> --engine strata|polystrata|basalt [--plan-only]
[--cancel-after <seconds>]` (Ctrl+C also cancels). The plan shows the steps, space needed
(remaining steps plus 1.5 GB left free), the free space on the library drive, the fingerprint and
the folder. A conversion (`convert.rs`) is a list of steps run by the installed Python:

| Engine | Steps | Output | Size |
|---|---|---|---|
| Strata GGUF | `qwen4_split_gguf.py`, `iq_pack.py --compat-bf16`, `make_profile.py --no-base` | `trunk40.gguf`, `pack/`, `expert-profile.bin` | 24.9 GB |
| Strata native pack (`.strata`) | `strata_tokenizer.py` (job `native-tokenizer`) | `tokenizer/tokenizer.json` | about 3x the tokenizer files read + 16 MiB (an upper bound) |
| PolyStrata | `strata_tokenizer.py` | `tokenizer/tokenizer/` | 14 MB |
| Basalt | `convert.py ... --mmproj <projector>` (else `--no-vision`) `--no-draft --compat-bf16`, `convert.py --verify`, `verify_split.py` | `*.basalt` pack | 36.9 GB, plus the projector's own size when the tower is converted in |

* Output goes to `<library>/derived/<engine>/<kind>-<fingerprint[..16]>/` with the `plinth-core`
  stamp written last. This is the layout adoption already uses, so adopted and converted files land
  in the same place; it is not `derived/<fingerprint>/`. Nothing is written next to the GGUF files.
* Work happens in `<final>.partial` under a `.lock` file. A finished step leaves `steps/<name>.done`.
  Resume is by step: a restart skips finished steps, deletes whatever the interrupted step left
  (including the converter's hidden `.<name>.<id>.partial` file) and runs it again. Inside a step
  nothing resumes.
* Cancel (Ctrl+C, `--cancel-after`) ends the Python process tree (Job Object), removes the unfinished
  step and, if no step had finished, the whole partial folder. A killed `plinth` leaves the partial
  folder; the next run cleans it up.
* Before any step the shards are checked against their pinned SHA-256 (about 6 minutes for 36 GB the
  first time, then recorded in `derived/.model-digests.json` with the size and the modification time to the nanosecond; see the notes of `plinth_runtime::digests` for what that can and cannot detect). A step is
  accepted by its own rule: exit code 0, the verifier's report for `convert.py --verify` (every tensor of the model's own GGUF is
  located in the pack or is one of its split families, none differs, no `FAIL` or `sha256 MISMATCH` line; the reference model's
  754 is the lower bound only for the verified set), `"problem_count": 0` for `verify_split.py` (a layer group or a down-expert type the MoE
  tail does not read is a `warnings` entry there, not a problem). The upstream pinned-hash `.bad` checks are not used.
* The split check gets every source part, not the first one. `verify_split.py` indexes the tensors of all parts and reports, as JSON, every
  split tensor it checked with its outcome (`ok`, `half_missing`, `bytes_differ`, `size_mismatch`, `rows_mismatch`, `unreadable`). It
  reads the verifier's report (`steps/verify.out`, via `PLINTH_VERIFY_REPORT`), which lists only six names, and derives the full list of
  tensors the pack check let through as missing from the pack and the sources. Both lists must agree: every such tensor has to be
  checked and `ok` in the split check, and the model's own list of split tensors (`PLINTH_SPLIT_EXPECTED`, read by Plinth from all parts)
  has to equal what the script found. `Accept::SplitChecked { parts }` (`convert::split_report_accepted`) accepts the step only when
  `problem_count` is 0, the part count is right, `reconciled` is true and every count adds up. Anything missing or unreadable means no
  stamp. The report format is taken from `verify_pack.py`'s source and from fixtures, not from a live Basalt run.
* The verify rule. A Basalt pack's stamp (`rules.verify_rule` in `build_stamp.json`) and the marker of each checking step
  (`steps/<name>.done`, line `verify-rule=...`) carry `basalt::verify_rule_id()`: the version of the acceptance rules
  (`VERIFY_RULE_VERSION`) with a short hash of `verify_split.py`. The rule is not part of the fingerprint, so a pack made before it
  keeps its folder. A pack with no rule or another one is planned as a conversion whose body is done: `convert::plan` says `missing`
  with only the checking steps to run (and the pack's size as already written, so it counts toward the cap), and `run` moves the folder
  back to its partial name, takes the stamp away, marks `convert` done and runs requant/mtp (if the model needs them), `verify`, the split
  check over every part and the clean-ups again. When they pass the stamp is written with the new rule; when one fails the pack is not
  used and its files stay for the next run. An old partial folder works the same way: a checking step's marker with no rule or another
  rule, or a pack verifier's marker with no `steps/verify.out`, is not done, so it runs again while the converted body is reused.
* A step's printed output is kept in `steps/<name>.out` (the last 1 MiB), which is how a later step reads a verifier's report.
* Write limits: the user approves a write cap (`plinth engine prepare --max-write-bytes`, the desktop's confirmed size plus what an
  interrupted run left). `run_capped` holds the whole work folder (temp files, finished and resumed steps) to the cap and to a
  free-space reserve while a step runs, and stops with `ConvertWriteCapReached` / `ConvertSpaceReserveReached`, naming what was
  written. Finished steps stay; a re-approval resumes. Only the verified set has exact sizes; every other model gets an upper bound
  from its own tensor table, marked as an estimate (`write_estimate.rs`). `PLINTH_MAX_NEW_BYTES` stays as a global budget on top.
  The Strata native tokenizer (`StrataAdapter::native_tokenizer_job`) goes through the same executor: its plan has `derived` (so the CLI
  applies `--max-write-bytes` and the desktop asks before it runs), a missing tokenizer is never built without an approved cap (the
  host sets the plan's own size plus `CAP_SLACK` for a start that converts), and a restart after an update refuses it like any other
  conversion. Its plan carries the identity of the `.strata` pack, its PLE table and the four tokenizer files (their content: the
  two large files by Plinth's digest records, read once and trusted while size and time stay the same), and
  `prepare` refuses `PlanInputsUnresolved` / `PlanInputChanged` on it exactly as on a GGUF plan; the desktop compares it with what the
  user approved, and the host compares its own plan with the same approval under its lock. The converter and control version are the
  derived folder's identity (its stamp), not the approval's.
* Polling and overshoot. While an external step runs, the work folder is measured every `convert::POLL_INTERVAL` (250 ms). A program can
  therefore write past the cap or the reserve by what it writes between two looks (about 0.35 GB at 1 GB/s) before it is stopped. Two
  more checks close that gap: the cap and the reserve are checked again when each step ends and once more right before the stamp, so a
  run that crossed a limit between looks is never stamped (the finished steps stay). A drive whose free space cannot be read stops the
  run with `ConvertFreeSpaceUnreadable` instead of going on blind.
* Events: `ProgressEvent` with the step label, the percentage and the tool's own last line.

The stamp's inputs include the converter files and the control version. A Plinth-installed Strata
Control (0.1.77, `make_profile.py` pinned) has other tool hashes than the prototype's 0.2.28, so
the Strata folder has another fingerprint than an adopted one and is converted again. PolyStrata and
Basalt fingerprints equal the adopted ones.

**Basalt RAM budget.** A launch sends no `--resident-budget-gib` at all: the engine sizes the
resident set itself, from the RAM it actually sees once its session and its (auto) expert cache
are up. Plinth used to guess the value from the free RAM sampled before launch (the verified 4.0,
later `clamp(free - 7.8 GiB, 0.25, 4.0)`), and on the owner's RTX 5070 Ti (16 GB) run
`20261209-224040-basalt` that guess was refused: it sampled 11.0 GiB free, wrote `3.2`, and the
engine -- session up, 8.25 GiB auto expert cache committed -- saw 9.0 GiB free against a 7.6 GiB
reserve and refused it (`error: --resident-budget-gib 3.1 too high: ...; max 1.3`). The engine's
free-RAM view at that moment is lower than any pre-launch sample (its own slots and cache are
already committed), so no subtraction made beforehand can stay below its line; running with no
resident budget is the measured-good configuration (`docs/evidence/basalt-official-vs-ours/`:
"Basalt made its own RAM and expert plan (no resident budget)", and it degrades by keeping fewer
experts -- `the hottest 6.07 GiB are kept in RAM` -- never by refusing to start). `resident-experts:
false`, `mmap-experts: true` and `expert-cache: auto` are unchanged. Basalt's `/health` still
answers before the model is loaded, so `EngineAdapter::warm_up` (Basalt: one one-token request)
runs after health, and a refusal that names a budget anyway is retried once with the key omitted
(`EngineAdapter::retry_launch`, `basalt::is_budget_refusal`). A warm-up (or start-up) failure now
carries the engine's own last `error:` log line and its run folder (`error::last_engine_error_line`,
`error::enrich_start_failure`, the `engine_error`/`run_dir` parameters of `start_failed` /
`engine_crashed`), so the error a person reads leads with the engine's words and keeps Plinth's
generic reason below them, instead of only "the engine refused its first request (HTTP 503)".

## Updates

**Check** (`Updater::check_all` / `check`, CLI `check-updates`). One entry per engine with the installed
version, the latest version, release-notes link, publish date, download size for this PC's backend,
`update_available`, whether GitHub publishes a SHA-256 for the files, whether the pinned compatibility
data is older than the new build (`compat_data`: the llama.cpp architecture list in plinth-hub is
generated from `b12971`; the CLI passes `LlamaCppBuild::pinned().tag`), the known issues, and the
build `rollback` would return to.

| Engine | Source | Update |
|---|---|---|
| llama.cpp | `ggml-org/llama.cpp` releases. `releases/latest` is a stable release (`v1.1.1`) whose only file is a pointer; its notes say `Nightly build: bNNNN` and that build's release carries the Windows zips. `--to` takes `bNNNN`, `NNNN` or a release tag. The files are those for the installed build's backend (CPU, Vulkan, CUDA 12/13 plus its runtime zip). | automatic |
| Strata | `Niko1221/Strata` latest release, compared with the release the pin comes from (`v0.2.29`, from the URL in `assets.rs`) | check only |
| PolyStrata | `simplexai-labs/PolyStrata` latest release, compared with `v0.2.20-poly.10-hotfix` | check only |
| Basalt | `jesdga95/basalt` latest release, shown for information | manual import only |

Strata and PolyStrata are not updated by themselves: each adapter is verified against one pinned
engine build plus control server, and a new release is untested with Qwen4-35B-A3B. Basalt's working
build comes from PR #1258, which no release carries.

*Requests.* One GET per question (`releases/latest`, `releases/tags/<tag>`; 30 to 90 KB each, GitHub's
API has no field selection). Answers are saved in `<library>/cache/updates/` and reused for 24 hours
(`--refresh` asks again with `If-None-Match`; a `304` is free). Addresses are tried in the order of
`Settings::github_mirrors` (`<mirror>/<official url>`, default `https://gh-proxy.com`), then the
official address; `PLINTH_NO_MIRROR=1` drops the mirrors. A source that answers a rate limit is left
alone until its reset time (`rate-limits.json`), and the saved answer is shown meanwhile. When no API
answers and nothing is saved, the latest tag comes from the redirect of `/releases/latest` and the
sizes from one-byte requests; that path has no checksums, so `update` refuses to install from it. A
GitHub token from `GITHUB_TOKEN` or `GH_TOKEN` is sent to `api.github.com` only (raising its limit),
never to a mirror, and is never written to a log, cache or report.

**Update** (`Updater::update`, CLI `update`; llama.cpp only):

1. Look up the release and the files for the backend of the active build (`--backend` overrides).
   Nothing to do when the active build is the target, or is already newer than the latest release.
2. Refuse (`Error::AlreadyRunning`, CLI exit code 4) when the active build is running. This is seen
   through the executable: Windows will not open a running program for writing, so a `plinth run` in
   another console counts too. `UpdateOptions::engine_running` lets a caller that knows say so.
3. Refuse a download above `max_download_bytes` (2 GB) or without room (twice the download plus 200 MB).
4. If the build is already in the library, skip to step 7. Otherwise download each file with the
   `plinth-runtime` downloader (resume, size and SHA-256 from GitHub's `digest`), check size and
   SHA-256 again, unpack into `engines/llama_cpp/<build>-<backend>.installing/` beside the old build.
   Before the first byte is fetched the checksums are settled (see "Where a checksum may come from").
5. `llama-server --version` must report the announced build.
6. Start-up test (`smoke.rs`), run from the new folder: with a small model (the smallest plain `.gguf`
   up to 1.5 GB that the library lists, or `--smoke-model`) the server loads it on a free loopback
   port with `-c 512`, `/health` must say 200, one 8-token chat request must answer 200, then the server
   is stopped. Each model folder is read through `plinth_runtime::library::folder_files`, so a model
   imported from another volume - its folder holds the manifest and `plinth.import.json`, and the
   weights stay on the volume the user keeps them on - is a candidate too, at the path its bytes are at.
   Without a model the server starts without one and must answer HTTP (a build without a
   model answers 404 to every path, which still proves the program and its DLLs load).
7. `engine.json` (with the release, file names, sizes, SHA-256 and which address answered), rename to
   the final folder, then `active.json` is written last. Old builds are pruned afterwards (see below).

Any failure before step 7 removes the staging folder and the bad download and leaves `active.json` and
the old build as they were; the `UpdateReport` has `outcome: failed`, the `failed_step`
(`lookup`, `download`, `verify`, `unpack`, `smoke_test`, `switch`) and a plain sentence. The smoke logs
and `report.json` are kept in `<library>/updates/<time>-llama_cpp-<tag>/`. The previous build is never
deleted. `rollback` writes `active.json` back to it after a version check (running builds are refused);
running it again goes forward.

`builds::installed()` (what the adapter's `plan` uses) puts the active build first; without
`active.json` the old rule applies (best backend, then newest). Folders with a `.` in their name are
skipped.

**Running instances in the desktop.** `EngineHost::update_engine(updater, engine, options, IfRunning, sink)`:
`Refuse` returns `AlreadyRunning` and changes nothing; `StopUpdateRestart` stops the instance, updates,
and starts the same model again with the same options and preset on the build that is active afterwards
(the old one if the update failed). `UpdateAndRestart` reports both halves. An update is kept only once the model
runs on the new build: if it does not start there, the old active pointer is written back, the model is
started again on the old build with its original launch settings, and the report says the update failed at
step `restart` (`rolled_back`, `old_build_restarted` and their errors keep both results). It is blocking inside
(`block_in_place`); the pure `Updater` calls are blocking and need `spawn_blocking` from async code.

The desktop app uses this from Settings ("Engine updates", `crates/plinth-desktop/src/real/engupd.rs`): check, one-click llama.cpp update with progress, the start-up test and rollback result, and `Updater::rollback` for going back to the previous build. Only builds with a pinned or GitHub-published SHA-256 get a button. Proof: `crates/plinth-desktop/tools/proof-engupd.mjs` against `examples/fake_github.rs` (a local fake of the GitHub release API; build with `cargo build -p plinth-engines --examples`).

**Known issues** (`data/known-issues.json`, `update::issues`). Per engine: `affects.up_to` (versions up
to it have the problem), optional `unaffected_commits` (hand-made builds with the fix), and what clears
it: `fixed_in` (a version) or `fixed_when_notes_mention` (strings looked for in the newest release's
notes). `IssueStatus.state` is `open` or `fixed_upstream`; the latter carries `badge_zh: "上游已修复"`
and `badge_en`, and `cleared_by` says why. The one entry today is Basalt's layer-count bug (official
builds before v0.7.0; cleared when the notes of the newest release mention `#1258`).

**Where a checksum may come from.** A mirror (`gh-proxy.com` or any other) delivers bytes; it is never the
only voice for both the bytes and their checksum, because a tampered mirror could serve a forged build
with a matching checksum. The expected SHA-256 of each file is taken, in this order, from
(`ChecksumTrust`, shown in `check-updates`, `UpdateReport.checksum_trust` and the `engine.json` record):

1. `pinned`: a checksum committed in Plinth (the `llama_cpp/catalog.rs` files of `b12971`).
2. `github_official`: the `digest` of the release asset from `api.github.com` itself, asked directly
   (with the user's `GITHUB_TOKEN` when there is one) even when the news came through a mirror.
3. `mirror_only`: only a mirror said it. The update is not installed, whatever the caller asks: it fails at
   step `verify` with a "Can't verify" message and downloads nothing, so such a build is never unpacked or
   started. There is no option to confirm it (the old `allow_unverified` and `--allow-unverified` are gone).
   A build the user got elsewhere is installed with the separate, explicit `plinth engine import` (it never
   goes online).
4. `missing`: no checksum anywhere. Never installed.

**Reusing a build that is already in the library.** `update --to <build>` for a folder that exists does
not download, but it does not trust the folder either. It is reused (tested, then made active) only when
its `engine.json` says an update installed it (`mode` `downloaded`, a `source` record) from the same
release with `pinned` or `github_official` checksums that match this release's, and the files in the
folder are exactly the ones listed in `source.files` (path, size, SHA-256, written after the build passed
its test). A manual import, a record that says `mirror_only`, a changed, missing or added file all end in
a `verify` failure ("will not switch to it") with the folder left alone.

Two sources that disagree are a refusal without a way to confirm: a mirror digest or size that differs
from the official one, or an official or mirror digest or size that differs from a pin (step `verify`,
nothing downloaded). Download links in a mirror's answer are used only if they start with the official
web address; otherwise the canonical `github.com/ggml-org/llama.cpp/releases/download/<tag>/<file>` is
used (mirrored the usual way). A download whose SHA-256 does not match is discarded and the next
address is tried; if none matches the update fails and the old build stays.

**Pruning old builds** (`Updater::prune_old_builds`, runs after a successful update unless
`UpdateOptions::prune_old` is false / CLI `--no-prune`). Per backend the two newest builds are kept, and
always the active and the previous build. Older builds are deleted only when they were downloaded by
Plinth (`engine.json` mode `downloaded`), live directly in `<library>/engines/llama_cpp` (the folder is
resolved first, so links and junctions are not followed) and their program is not running. Hardlinked
and by-reference imports are never touched, and nothing outside the library is. The report lists
`pruned` builds and `reclaimed_bytes`; a prune problem never fails the update.

## Disk budget (`PLINTH_MAX_NEW_BYTES`)

A hard cap on the new bytes Plinth may write into a library, for proofs and tests that must not
fill a disk. Unset (or empty) means no limit and nothing is tracked. A value that is not plain
digits is an error, never "no limit". The implementation is `plinth_runtime::budget`.

* The running total is `<library>/.budget.json`, shared by every run and process (exclusive file
  lock per update). Delete the file to start a new budget. It counts bytes *written*, not bytes
  still on disk.
* Before a step starts it asks for its planned bytes and is refused with a plain message when
  they do not fit ("Nothing was written"): the `plinth-runtime` downloader (size of the file, or
  the missing part when resuming), every unpack (`extract_zip`, `extract_tar_gz`, the llama.cpp
  `unzip`; exact size of the selected entries), every conversion step (`Step::est_bytes`, and the
  whole job first), and the install and update flows as a whole (download plus about twice as
  much for unpacking, an estimate; the unpack then asks again with the exact size).
* While writing the step reports its bytes, and the path it writes them into: a download charges its partial file, so a
  resumed download adds only its own bytes to what an earlier run charged for the same file (bytes that were on disk before
  the ledger existed have no record), and the record follows the file onto the store blob or the asset's destination. When the
  real total passes the budget, the download deletes its partial file, an unpack stops (the caller removes the staging folder),
  and a conversion step's program is ended and its output deleted. The deleted bytes are taken back out of the ledger, and only
  those really deleted: a partial that could not be deleted keeps its bytes counted and its record with them.
* Hardlinks (library imports, derived-folder adoption) write nothing and are not counted.
* The native pack counts like any other write: the 34.4 GB download (or the 4.17 GB patch), the pack the applier rebuilds
  (charged on its `.partial` file, moved to the final name by the rename), and the patch is given back as soon as it is
  deleted, for what it was charged.
* Errors reuse existing variants so the desktop's exhaustive matches keep compiling:
  `plinth_runtime::Error::InvalidRequest` and `plinth_engines::Error::Unsupported`, both with
  the full sentence. `Library::budget()`, `Downloader::with_budget`, `Updater::with_budget` and
  `convert::run_with_budget` take a budget explicitly (tests); the plain calls read the variable.
  `Updater::with_budget` also gives the budget to the downloader the updater made itself, so an engine update's
  download counts against the same budget as its unpacking (a downloader passed to `with_downloader` keeps its own).

**What the budget guarantees**

* *Per library.* The ledger belongs to one library folder. Two libraries have two budgets.
* *Cumulative.* It counts every byte written over all runs, until `.budget.json` is deleted; a deleted file is not
  given back, and a step that deletes what it wrote and calls `refund` is. The ledger also records the paths it charged
  (the store blob of a download, the folder of a conversion), and the desktop's cache cleanup gives back only the bytes
  charged for a path it really deleted: a file that was there before the ledger, or that the ledger never charged, frees
  disk space but no room.
* *Ask before write.* An engine update asks for download plus unpacking (about three times the zips) before it
  fetches anything; the download then asks for the size of each file before the first byte, and the unpack asks for
  the exact size of its entries before the first file. A refusal writes nothing. Bytes are counted as they are
  written, and the step that passes the limit stops and removes its output.
* *In-process reservations.* The planned bytes of steps that are running at the same time in one process are held
  back, so two parallel steps (two downloads, a download and an unpack) cannot both claim the same remaining room.

**What it does not guarantee**

* *No cross-process reservation.* Another process using the same library sees only the bytes already written, not
  what a running step has planned. Two Plinth processes can both be told "it fits" and together go over the limit; the
  one that crosses it during writing is stopped, but the overrun is by what both wrote until then.
* It does not bound the space on disk (see "counts bytes written"), does not cover files other programs write, and does
  not count hardlinked files.
* It is not a security boundary: it is a guard for proofs and tests, and unset means no limit.

## Deviations from ADR 0002 (and why)

1. **`HardwareFacts` instead of `HardwareProfile`.** `plinth-runtime` is being written in parallel.
   `HardwareFacts` holds only GPUs (name, vendor, VRAM total/free, compute capability, driver),
   RAM total/free. `EngineAdapter::probe_support` and `launch_spec` take `&HardwareFacts`;
   integration maps the real profile onto it or swaps the type. `HardwareFacts::probe_basic()`
   (nvidia-smi + `GlobalMemoryStatusEx`) exists only so the CLI works until then.
2. **Added trait methods:** `recommend_build`, `import`, `installed`, `presets`, and `probe_model`
   (default: same as `probe_support`; the Qwen4 engines override it to refuse other models). The ADR
   trait has no way to express "which build would you install for this PC", "bring an existing build
   in", "which builds exist", "which presets do you have" or "can you run this model", all of which
   the UI needs.
3. **Downloads go through a small blocking `Downloader` trait** (`download.rs`). The ADR trait
   methods are synchronous, so the seam is too. The default implementation is the `plinth-runtime`
   downloader (`RuntimeDownloader`, its own tokio runtime; do not call it from async code, use
   `spawn_blocking`). Tests can swap in their own.
4. **`LaunchSpec` also carries an `Endpoint`** (backend port, health path, alias) next to command,
   args, env and cwd, because the supervisor needs it to poll health. `Prepared` carries the backend
   port (chosen in `prepare`).
5. **`Prepared.fingerprint`** is a SHA-256 over the launch inputs for llama.cpp (it reads the GGUF in
   place and has no derived artifact). For the Qwen4 engines it is the `plinth-core` stamp
   fingerprint of the derived files.
6. **Run folders use UTC time** (`yyyymmdd-hhmmss-<engine>`).
7. `LaunchSpec.cwd` is the library root for llama.cpp, so the engine never writes into a build folder
   (which may hardlink an existing build). The control-server engines run in their run folder.
8. **Type additions for multi-part engines:** `InstalledBuild.components` / `FoundBuild.components`
   (named extra paths: Python, control folder, CUDA runtime, converter), `ModelFiles.companions`
   (tokenizer files of a native pack), `Prepared.artifacts` (named derived files the launch uses),
   and `LaunchSpec.files` with the `{run_dir}` placeholder (small config files the supervisor writes
   into the run folder; `LaunchSpec::resolve` fills in the folder, doubling backslashes inside
   `.json` files).
9. **The supervisor pushes events and owns the engine's whole cleanup.** `Supervisor::subscribe()` /
   `EngineHost::events()` deliver `EngineEvent::{Started, Ready, Crashed, Stopped}` from a cleanup task per instance, so
   the desktop needs no polling; a crash also detaches the gateway backend (clients get "no model is running"). The task owns
   the child, its job and the model's locks: a dropped `start` future stops the instance it made, a job that still reports
   processes (or cannot be queried) after the cleanup timeout is `CleanupStuck` with the count, is retried in the background,
   and refuses a new start, and the locks are never let go before the kernel accounts for no process at all. A crashed instance is
   only replaced once its cleanup has finished (checked without blocking on the task's completion); until then the start is
   refused and the crashed or stuck state stays visible. The completion is a shared `CleanupPhase` a `watch` channel carries (every
   stop waits on its own clone; nothing consumes it), so a second stop, a dropped wait or a start cannot take "not finished" for
   "finished"; a Host switch whose `stop()` does not confirm the old job empty refuses instead of starting beside it. A Host-level
   guard stops the instance when a start is dropped after the supervisor said ready but before publishing (warm-up, the native API
   probe, `switch.probing`), so no unpublished engine keeps the model's locks.
10. **Metrics and remote gateway** (this change, not in the ADR text): `EngineHost` gained a public
    `metrics` field and creates the service itself (`EngineHost::new(library, gateway)` is unchanged;
    `with_metrics` takes your own). `GatewayConfig` gained `security`; `ActiveBackend` gained
    `engine: Option<EngineId>` (only `host.rs` and the CLI construct it). The history is JSONL files,
    not SQLite (see "Metrics"). Management routes need `HostManager::attach...`; without it they say 501.
11. **Not done / limits.** Loading progress is `null` for llama.cpp b12971 (it prints none). With
    several non-NVIDIA adapters the PDH source cannot name them or give their total memory (it shows
    the adapter LUID). The firewall check does not recognise a rule for every program and every port
    (see "Remote gateway"). `plinth run`/`gateway` end on Ctrl+C; the partial last minute of samples
    is written on a clean stop only. Context used (`/slots` `n_prompt_tokens`) is the b12971 meaning.
    The remote gateway speaks plain HTTP: the key travels in clear text on the LAN, so use it on a
    trusted network (or behind a VPN such as Tailscale) and not across the internet.

## Measured vs estimated

Measured on this machine (RTX 5070 Ti 16 GB, driver 621.40, 32 GB RAM, existing build b12971 CUDA 12.4):
Qwen4-35B-A3B UD-Q4_K_XL, balanced preset (`-c 4096 -ngl 99 --n-cpu-moe 25 -ot per_layer_token_embd=CPU`)
loads in about 18 s (warm file cache) and answers on all six gateway paths; video memory in use
rose from 3.0 GB to 14.5 GB. Estimated, not measured: the CUDA 13 build (never run here), the
Vulkan build, the `long_context` and `low_vram` splits, behaviour on other GPUs, and the KV-cache
estimate (an upper bound from the GGUF header). The Qwen4 engines were measured with the small proofs
listed in `engines-test-library/REPORT.md` (Strata native, Strata GGUF, PolyStrata: ready in 10 to 34 s,
six requests each, clean stop; Basalt: load attempted, failed on a free-RAM check, recorded verbatim).

## Tests

`cargo test --workspace`: unit tests (GGUF reader, hardware choice, flags per preset, quoting
and `.bat`, import by hardlink, zip-slip, downloader resume/hash, Job Object kill, Anthropic
translation; the Qwen4 pins, refusal wording, hardware gates, argv and config JSON of each engine,
stamp round trip, identity mismatch refusal, source-record trust rule, run-folder files) and
`tests/stack.rs`, which runs the supervisor and gateway against a fake engine
process (this test binary re-run on a hidden test): SSE arrives incrementally, native vs translated
`/v1/messages`, engine switch keeps the address, one resident instance, crash and start-up failure
with log tail, pushed crash/stop events, security checks, access log content, aborted streams.
`tests/remote.rs` covers the remote gateway and the history on the same fake engine: no start without
a key, 401/200 with `Authorization` and `x-api-key`, loopback exemption only when set, management
split (own key, 403 from the LAN address, id validation, stop), 10 wrong keys then 429, 413, records
with the engine's token counts and the measured first-token time, CSV and series queries, history on
disk, exclusive port and restart on it, and a real connection to this PC's LAN address counting as a
remote client in the record and the access log.
`plinth-cli/tests/ctrl_c.rs` (Windows, no harness) starts `plinth run` in its own console with a
fake `llama-server.exe`, sends a real `CTRL_C_EVENT`, and checks exit code 0, the "Stopped" line, a
free engine port and gateway port, and no engine process left.
