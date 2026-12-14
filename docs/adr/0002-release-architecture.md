# ADR 0002: Release architecture, crate split and contracts

Status: accepted (release plan, see `docs/release-plan.md`)
Date: 2026-12-06

## Context

Plinth is a general platform that matches **any popular Hugging Face model** to **a local inference
engine** on the user's own Windows PC, and runs it behind one local API. The first release may be
fully verified only on Qwen4-35B-A3B (SC117), but it must judge and run as many popular HF models as
it honestly can, and a beginner must be able to get from "installed" to "chatting" without knowing
what GGUF, quantisation or VRAM are.

ADR 0001 built `plinth-core` (content store, manifests, fingerprints). This ADR splits the rest so
several people can build it in parallel without editing each other's crates.

## Crates

```
crates/plinth-core      (done)   sync, no network: cas, manifest, fingerprint, hash
crates/plinth-hub       (new)    HF metadata without downloading weights; compatibility; estimates; catalog
crates/plinth-runtime   (new)    hardware profile; downloader into the store; data root and settings
crates/plinth-engines   (new)    engine adapters, process supervisor, unified local gateway
crates/plinth-cli       (exists) `plinth` CLI; each crate adds subcommands for validation
crates/plinth-desktop   (new)    Tauri 2 shell; UI from design/mockups; onboarding tutorial
```

Dependency direction (no cycles, no upward calls):

```
plinth-desktop, plinth-cli
   -> plinth-engines -> plinth-runtime -> plinth-core
   -> plinth-hub ------------------------^ (hub may use runtime's HTTP client and settings)
```

* `plinth-hub` must not depend on `plinth-engines`. Engine capability tables live in `plinth-hub`
  (`compat`), because judging a model must work before any engine is installed.
* Async runtime: `tokio`. HTTP: `reqwest` with `rustls` (no OpenSSL on Windows). Errors: `thiserror`
  per crate. Serialisation: `serde`. All public types that reach the UI derive `Serialize`.
* Each crate owns its types. `plinth-desktop` maps them to the UI; there is no shared "god types"
  crate.
* New workspace dependencies go into `[workspace.dependencies]` in the root `Cargo.toml`.

## Data root

Settings live in `%APPDATA%\Plinth\settings.json`. Everything large lives under a **library root**
the user picks in onboarding (default: the fixed disk with the most free space, `X:\Plinth`, on
Windows; the person's own `~/Plinth` on Unix, where the root volume's `/Plinth` belongs to root). A
second library root on another volume gets its own store (hardlinks do not cross volumes).

```
<library>/store/                 plinth-core CAS (sha256/<2>/<64>, index.json, tmp/)
<library>/models/<owner>/<repo>/<revision>/plinth.manifest.json  + materialised file links
<library>/engines/<engine>/<version>/   installed or imported engine builds (+ engine.json)
<library>/derived/<fingerprint>/        conversion output with plinth-core stamp
<library>/runs/<yyyymmdd-hhmmss>-<engine>/  launch spec, stdout/stderr logs, access log
<library>/downloads/                    partial downloads (.part + .part.json state)
```

Imported folders the user already had (for example `<workspace>\models\SC117\...`) are
**never moved or rewritten**: they are hashed and hardlinked into the store when on the same volume,
otherwise referenced in place.

## plinth-hub: judge a model without downloading it

Endpoint list from settings: `https://hf-mirror.com` then `https://huggingface.co` (order and an
optional proxy are user settings). Every request has a timeout and a small concurrency limit;
`HF_TOKEN` is optional, read from settings, never logged.

1. **Repo listing**: `GET {ep}/api/models/{repo}/tree/{rev}?recursive=true` gives every file with
   size and, for LFS files, `lfs.oid` (the SHA-256). The store can tell **before downloading**
   which files it already holds (dedup across repos and quant tiers by hash).
2. **config.json / tokenizer_config.json / generation_config.json**: small, fetched whole.
3. **GGUF header by HTTP Range**: read `bytes=0-` in growing windows (1 MiB, doubling, cap 256 MiB)
   until the metadata key/values and tensor infos are parsed. For split GGUF only the first shard
   is read. Output: `general.architecture`, block count, embedding size, head counts (incl. KV
   heads), context length, rope/YaRN keys, expert count/used, file type, per-tensor types and
   sizes, chat template presence, split count.
4. **safetensors header by HTTP Range**: 8-byte length, then the JSON header: dtypes, shapes,
   parameter count. Sharded repos read `model.safetensors.index.json` first.
5. **Quantised variants**: `GET {ep}/api/models?filter=base_model:quantized:{repo}` (and the
   `gguf` library filter) finds GGUF repos of a safetensors-only model, so the user can pick a
   runnable file for a model nobody published as GGUF in that repo.
6. **Discovery**: `GET {ep}/api/models?library=gguf&sort=trendingScore` and `sort=downloads`,
   grouped by base model.

`compat` decides, per (model file set, engine build, hardware):

* `Runnable` / `RunnableWithOffload { gpu_layers | cpu_moe }` / `NeedsConversion` /
  `Unsupported { reason }`, plus `verified: bool` (true only for combinations we have actually run).
* llama.cpp support comes from the **architecture list of the pinned llama.cpp build** (generated
  from that tag's `src/llama-arch.cpp` by a script and committed as data), not from guesses.
  Strata, PolyStrata and Basalt are marked supported only for the files they were verified on.
* Estimates are always labelled as estimates: weights = file bytes; KV cache = `2 * layers *
  ctx * kv_heads * head_dim * bytes(kv type)` (sliding-window and MLA layers handled where the
  header says so); plus a measured-per-engine compute overhead table. Output: VRAM, RAM, disk, a
  recommended context and offload split for the given hardware, and the reasons in plain words.

Catalog: a generated `catalog.json` snapshot (small: metadata only, made by the hub's own probe
over the top trending/downloaded GGUF repos) ships offline in the app and is refreshed online.
Starter picks for beginners are chosen by the estimator per VRAM tier, not hand-written claims.

## plinth-runtime: hardware, downloads, settings

* `HardwareProfile`: CPU name/cores, RAM total/free, GPUs (name, vendor, VRAM, driver, CUDA compute
  capability via `nvidia-smi --query-gpu`, fallback DXGI adapter list), per-volume free space and
  media type (NVMe / SSD / HDD via `Get-PhysicalDisk`/WMI), OS build. Probe must finish < 2 s and
  degrade field by field, never fail as a whole.
* Downloader: HTTP Range resume (`.part` + JSON state), mirror fallback in endpoint order with
  resume across mirrors, 2 parallel files and 4 range requests per file by default (both are
  settings: `downloads.parallel_files`, `downloads.range_requests`; the `hf_xet`
  timeout problem), streaming SHA-256 checked against `lfs.oid`, then `Cas::import` (same volume,
  hardlink) — a bad hash goes to `downloads/quarantine/`, never into the store. Free-space check
  before start (512 MiB kept free). Progress as events (bytes, rate, ETA, current endpoint).
* Settings: library roots, endpoints, proxy, token, gateway port, language, telemetry = off.

## plinth-engines: adapters, supervisor, gateway

Adapter trait (PRD 4.4), one implementation per engine:

```rust
trait EngineAdapter {
    fn id(&self) -> EngineId;                                   // llama_cpp, strata, polystrata, basalt
    fn probe_support(&self, hw: &HardwareProfile) -> Support;   // level + plain-language reasons
    fn discover_existing(&self) -> Vec<FoundBuild>;             // read-only scan of known locations
    fn install(&self, version: &BuildRef, sink: &dyn Progress) -> Result<InstalledBuild>;
    fn plan(&self, model: &ModelFiles, opts: &LaunchOptions) -> Result<PrepPlan>;  // links, conversions, space
    fn prepare(&self, plan: &PrepPlan, sink: &dyn Progress) -> Result<Prepared>;   // fingerprinted
    fn launch_spec(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareProfile) -> LaunchSpec;
}
```

* `LaunchSpec` is a full command line, env and working dir that the user can view, copy and export
  as `.bat`.
* llama.cpp is the general engine. Builds are pinned release assets chosen by hardware (CUDA 12/13
  by driver and compute capability, Vulkan, CPU), or an existing local build imported read-only.
* Strata, PolyStrata and Basalt are ported from the Node prototype
  (`<workspace>\local-inference-manager\src\adapters.js`, `strata-gguf.js`,
  `polystrata.js`, `basalt-*.js`) and are verified with Qwen4-35B-A3B only. Every model is offered to them, with a warning
  before the start, and the engine decides; Basalt has no gate.
* Supervisor: one resident instance at a time (first release), random free backend port, health by
  polling the engine's own endpoint, crash capture with the last log lines, clean stop on app exit
  (Job Object so children die with Plinth).
* Gateway: fixed `127.0.0.1:17870` by default. Remote access (`0.0.0.0` or a chosen interface) is an opt-in setting added in the release plan item 9: it requires an access key on every request, and the management API stays loopback-only unless separately enabled with its own key. `/v1/models`, `/v1/chat/completions`,
  `/v1/completions`, `/v1/embeddings` proxied with SSE streaming; `/v1/messages` (Anthropic)
  passed through when the engine has it, otherwise translated to chat completions. Switching the
  active model stops the old instance and starts the new one; clients keep one address. Access log
  JSONL per run.

## plinth-desktop: shell, UI, onboarding

* Tauri 2, plain HTML/CSS/JS from `design/mockups` (no framework), tokens from
  `design/tokens/tokens.css`, icons from `design/icons`, brand from `design/brand`.
* UI talks to Rust only through Tauri commands and events. Command names are `snake_case`,
  grouped by crate: `hardware_profile`, `hub_search`, `hub_probe`, `hub_compat`, `catalog_starters`,
  `library_list`, `library_import_folder`, `download_start|pause|cancel`, `task_active` (the runs still going, so a
  reloaded page can bind to one again), `engine_list`,
  `engine_install`, `prepare_plan`, `prepare_run`, `instance_start|stop|status`, `gateway_status`,
  `settings_get|set`, `logs_tail`. Events: `task://progress`, `instance://state`, `log://line`.
* The shell first ships against a mock backend (fixtures that match the crates' types), then is
  wired to the real crates.
* The webview has no remote content and a strict CSP; only the commands above are exposed.

## Consequences

* Parallel work is possible: hub, runtime, engines and desktop are separate crates with the
  contracts above. The root `Cargo.toml` and `Cargo.lock` are the only shared files; whoever merges
  resolves them.
* "Popular models" support is honest and broad: anything whose GGUF architecture the pinned
  llama.cpp build lists can be judged and run, without per-model code, and the UI says when a
  combination is unverified.
* The prototype stays as reference and as the source for porting the three Qwen4-specific engines.
