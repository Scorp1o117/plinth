# Plinth Engine Contract v1 (`plinth.engine/v1`)

Status: **design, phase 1** (review gate: Claude酱, DeepSeek酱, GPT酱).
Target: 0.2.0 "Nexus"; first consumer: the 0.1.9 two-instance preview.
Authority: **§10 of `docs/instances-v1.md`** (PR #183, `Scorp1o117/instances-design`) is the list the
registry needs. Where an earlier draft of this document differed, §10 wins. This document follows
§9 (guardrails), §10 (required contract) and §11 (open questions) of that design.
Code: `crates/plinth-engines/src/contract/` (skeleton, nothing calls it yet),
`crates/plinth-engines/src/contract/fake.rs` (the fake value) and
`crates/plinth-engines/src/bin/plinth_fake_engine.rs` (its helper process). Suite:
`crates/plinth-engines/tests/contract_v1.rs`.

Written against `origin/main` at `0e0d557`. Every claim about today's code cites the file and line.
Choices are marked **v1 decision**; unresolved things are in [§17 Open questions](#17-open-questions),
not invented in code.

The owner's rules this contract keeps, repeated where they decide:

1. Estimates are display and diagnosis only; they never refuse a start. Only a structural
   impossibility blocks.
2. Models and engines are decoupled: no rejection by model name, size or family; no engine version
   locks.
3. Requested / Supported / Effective GPU sets are separate; `device_set` is diagnostics and warnings,
   never a gate; multi-GPU facts come from the real source/binary/probe, not a guessed `--help`.
4. The person's explicit setting wins over a Plinth-generated parameter.
5. Manifests are untrusted input; 0.2.0 loads built-in, signed descriptions only; a manifest must not
   become a way to run a program.
6. Failure is observable: the engine's own text, exit code and log location, unchanged.
7. The contract is versioned; a manifest carries `min_core_version`; a core upgrade never silently
   breaks an old manifest.
8. One instance crashing never takes down another instance or the gateway.

**Design-gate decision (recorded):** even request-driven auto-load may not refuse a start on an
estimate. The contract contains **no refusal path based on estimated memory or fit**. Estimates and
`device_set` are warnings; only `capabilities.can_run_on == No { reason }` (a structural reason)
blocks.

---

## 0. The minimal v1 surface

Exactly §10.1, no more. Telemetry, queueing, restart policy, eviction hooks, estimates and fit checks
are **not** in the contract (§10.2): Plinth measures per pid already, the gateway owns scheduling and
admission, the registry owns restart policy, and the estimator is display only.

| # | Part | Exact shape (this skeleton) | Replaces today |
| --- | --- | --- | --- |
| 1 | describe | `Engine::describe(&EngineBuild) -> EngineDescription { engine_id, version, backend, commit, build_dir }`; no program run, no side effects | `BuildRef` + `InstalledBuild` (`types.rs:246-290`) read from `engine.json` (`engine_build.rs:77-130`) |
| 2 | launch with port as argument | `Engine::launch(&Prepared, &Preset, &HardwareFacts, port: u16) -> ContractResult<LaunchSpec>`; `Prepared` has **no port**; one `Prepared` launches any number of times. An error starts no child: the supervisor releases the port reservation and keeps the error verbatim | `Prepared.port` (`types.rs:927-940`) + `EngineAdapter::launch_spec` (`adapter.rs:222`) |
| 3 | health / readiness | `Engine::health(&LaunchSpec) -> Future<Health>`; `Health { state: Ready \| Loading \| Refused(EngineError), path, ready_timeout, warmup }` | `Endpoint.health_path` + the 250 ms `/health` poll (`supervisor.rs:387-427`) + `warm_up` (`adapter.rs:243-251`) |
| 4 | stop | `Engine::stop(&LaunchSpec) -> Option<StopPlan { request, deadline }>`; `None` = Plinth kills the tree | `child.start_kill()` + `JobObject::terminate` (`supervisor.rs:696-780`, `job.rs:404`) |
| 5 | device set | `Engine::device_set(&Prepared, &HardwareFacts) -> DeviceSet { requested, effective: Cards(Vec<usize>) \| Unknown, why }`, plus `device_set_readonly` (default `Unknown`, never runs a program) | `EngineAdapter::gpu_plan` → `GpuPlan` (`adapter.rs:144`) |
| 6 | capabilities | `Engine::capabilities(&EngineBuild, &HardwareFacts) -> Capabilities { side_inputs, extra_args: Accepted \| Refused, model_formats: Known(list) \| Unknown, can_run_on: Yes \| No(structural reason) \| Unknown }`; `reads(format)` is `Yes \| No(reason) \| Unknown`, and only a proven No blocks | `caps` (`Cap`, evidence, `plinth-caps.json`), `adapter.rs:29-67` `side_inputs`, argument checks |
| 7 | manifest | `EngineManifest { schema: 1, contract, min_core_version, engine_id, version, backend, build_dir, executable, health_path, accepts_extra_args, toolchain, arch }`; trust is set by the **loader**, never read from the file | `engine.json` + `plinth-build-manifest.json` (`build_manifest.rs`), `BuildRef` |

**Out of scope for 0.1.9** (and therefore for this phase): preparation/conversions, the estimator and
fit report, telemetry, queueing, restart/backoff, eviction, installation/update, UI, third-party
manifests, and any contract method that starts, signals or kills a process.

### The shape in one sentence

An engine is a **pure describer**: it answers six questions with values and owns no process, no port
and no "current instance". Plinth reads the `LaunchSpec`, starts exactly that child in one job object
(or process group), polls the declared health path, performs the declared stop request (or kills the
tree), and measures the instance itself.

---

## 1. Why the contract exists

Today Plinth runs one engine behind one gateway, and that is baked into three owners:

* `crates/plinth-engines/src/supervisor.rs:106`
  ```rust
  type Current = Arc<Mutex<Option<Instance>>>;
  ```
  One resident instance; `start` (`supervisor.rs:257-491`) refuses when the slot is occupied; `status`,
  `stop`, `log_tail` and `engine_pids` read the same slot (`supervisor.rs:493-560`).
* `crates/plinth-engines/src/gateway/mod.rs:193`
  ```rust
  backend: RwLock<Option<ActiveBackend>>,
  ```
  One forwarded backend (`gateway/mod.rs:165-173`, `set_backend` at `:579`).
* `crates/plinth-engines/src/adapter.rs:222`
  `fn launch_spec(&self, prepared, preset, hw) -> LaunchSpec`, with the port already chosen inside
  `prepare`/`prepared_readonly` (`Prepared.port`, `types.rs:927-940`). The engine is never handed a
  port by the caller, so one prepared plan cannot be launched twice and a port retry re-prepares.

The engine-specific code is real and stays: four adapters, capability probing (`caps`), the three-set
GPU plan (`gpuplan`), device binding (`devices`), a supervisor with a job object and a cleanup phase,
and a metrics sampler. What is missing is the seam between "what an engine is" and "how many of them
run". PEC v1 is that seam, built out of the existing pieces rather than beside them:

```text
Instance Registry (DeepSeek酱)   owns: aliases, instance files, ports, run folders, routing,
                                        lifecycle events, per-pid metrics, restart policy, queue
        │  Arc<dyn Engine> (values only)
PEC v1                            owns: the trait, the values, the manifest/version rules,
                                        the three-way error model, the passive contract
        │  reuses
plinth-engines today              adapters, caps, devices, gpuplan, job objects, supervisor mechanics
```

---

## 2. The contract is passive: it never spawns or kills

This is the security requirement and the isolation requirement in one.

* `launch` returns a `LaunchSpec`. **Plinth** creates the process (one job object on Windows, one
  process group on Linux), holds the model's shared locks, waits for readiness, publishes the route,
  and kills the tree on stop. The contract cannot run a second program, a helper, or a shell.
* An adapter is therefore not a place where a manifest can smuggle a command: the only thing a
  manifest can say is which **build** it describes, and the code that turns a build + model into a
  `LaunchSpec` ships in Plinth.
* `LaunchSpec.executable` must be an **absolute file inside the verified build directory**:
  no PATH lookup, no shell, no command string. `args` is an argv list (`Vec<String>`), one element per
  argument. `LaunchSpec::validate(&build_dir, port)` checks:
  * the executable is absolute and, after `canonicalize`, inside the canonical build folder;
  * the file exists;
  * `endpoint.port == port` (the caller's port, never an engine's own);
  * the health path starts with `/`;
  * every `files[].name` is one plain name inside the run folder: exactly one normal component, no
    `/` or `\`, no `:` (drive or alternate data stream), not `.`/`..`, not empty.
* Device binding that needs an environment variable (`CUDA_VISIBLE_DEVICES`, `HIP_VISIBLE_DEVICES`,
  ...) goes in `LaunchSpec.env` **for that one child**. Nothing may call `std::env::set_var` on the
  Plinth process. The production tree is already clean here; the only `set_var` calls are test
  fixtures (`nvml.rs` tests under `#[cfg(all(test, windows))]`, desktop test helpers).
* A stop is either a `StopPlan` (an HTTP request or one stdin line, performed by Plinth) or `None`
  (Plinth kills the tree). The contract never sends the request and never calls `kill`.
* **Trust is loader state, not file data.** `EngineManifest.trust` is `#[serde(skip)]`: a JSON file that
  writes `"trust": {"kind": "built_in"}` is still `ManifestTrust::External` when it is read, and is
  refused. Only the loader — a compiled-in constant, or a bundle whose signature it verified — can set
  `BuiltIn`/`Bundled`. This is also why an external file can never use an absolute build path.
* **A build's own program may only be run through a `ProbeRunner`.** `device_set` is the one query that
  may need `--help`/`--list-devices`; the adapter calls the runner it was constructed with, and the
  runner (Plinth's code) enforces the absolute executable inside `build_dir`, an argv list, a timeout
  and a per-child environment. `device_set_readonly` never calls it. There is no other probe path.

The process mechanics already exist and stay where they are: `JobObject` (`job.rs:200-670`), the
cleanup task that owns the child, the job and the model's locks from the spawn on
(`supervisor.rs:617-782`), and the log folder per run (`library.rs:49-68`).

---

## 3. The Rust surface

### 3.1 `Engine`

```rust
pub trait Engine: Send + Sync {
    fn manifest(&self) -> &EngineManifest;

    // 1. describe: build facts, no program run, no side effects
    fn describe(&self, build: &EngineBuild) -> EngineDescription;

    // 6. capabilities: formats, side inputs, extra args, the hardware tri-state
    fn capabilities(&self, build: &EngineBuild, hw: &HardwareFacts) -> Capabilities;

    // 5. device set: diagnostics and warnings only, read-only variant included
    fn device_set(&self, prepared: &Prepared, hw: &HardwareFacts) -> DeviceSet;
    fn device_set_readonly(&self, prepared: &Prepared, hw: &HardwareFacts) -> DeviceSet;

    // 2. launch: the caller's port is an argument; `Prepared` has no port. An error starts no child.
    fn launch(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts, port: u16)
        -> ContractResult<LaunchSpec>;

    // 3. health: one readiness read; path, deadline and the warm-up declaration travel with the answer
    fn health<'a>(&'a self, spec: &'a LaunchSpec) -> Fut<'a, Health>;

    // 4. stop: an optional graceful request; None = Plinth kills the tree
    fn stop(&self, spec: &LaunchSpec) -> Option<StopPlan>;
}
```

* The trait is **object safe**: a registry holds `Arc<dyn Engine>` and may hold **two for the same
  engine id** in one process. `health` is the only asynchronous method, so it returns
  `Fut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>`, the same boxed-future pattern the
  management API uses (`manage.rs:31`).
* No method takes an `&mut self`; no method reads a process-global "current". An adapter object can be
  cloned, held twice, or rebuilt from the same values with the same answers.
* `launch` is infallible by shape: structural problems (format, build, hardware) belong to
  `capabilities`/`describe`; the registry validates the returned `LaunchSpec` before the spawn.

### 3.2 The values, in one table

| Type | Purpose | Notes |
| --- | --- | --- |
| `ContractVersion` | `plinth.engine/v1` | Parsed, not stringly compared |
| `EngineKey` | open engine identity (`llama_cpp`, `strata`, `polystrata`, `basalt`, `plinth_audio`, `fake`) | Validated; not the closed `EngineId` |
| `EngineManifest` | signed build description | `schema: 1`, `contract`, `min_core_version`; trust is loader state |
| `EngineBuild` | the installed build | Projection of `InstalledBuild` with `EngineKey` |
| `EngineDescription` | describe output | engine id, version, backend, commit, build dir |
| `Capabilities` | what the build reads and can run on | `SideInputs`, `ExtraArgs`, `FormatSupport`, `RunOn` |
| `FormatSupport` / `Support` | what formats the build reads | `Known { formats }` or `Unknown`; `reads()` is `Yes`/`No`/`Unknown`, and only a proven `No` blocks |
| `ProbeRunner` / `ProbeRequest` | the one way `device_set` may ask the build | Plinth runs it; executable-inside-build, timeout, argv, per-child env |
| `DeviceSet` | requested/effective devices | diagnostics only; `Unknown` is honest |
| `ModelRef` | the files an instance reads | `files[0]` is given to the engine; folders allowed |
| `Prepared` | a port-free prepared launch | one value launches any number of times |
| `LaunchSpec` | the exact child Plinth starts | absolute executable, argv, env, endpoint, files |
| `Health` / `Readiness` | one readiness read | Ready / Loading / Refused(engine text) |
| `Warmup` | the "answered /health but refuses the first request" case | Basalt |
| `StopPlan` / `StopRequest` | the optional graceful stop | Plinth performs it |
| `StructuralBlock` / `BlockCode` | structural refusals | the only thing that blocks |
| `EngineError` | the engine's own failure | message verbatim, exit code, log location |
| `ContractError` | `Blocked(StructuralBlock)` or `Failed(EngineError)` | no memory verdicts |

Serialization: the manifest, capabilities, device set, launch spec, health and stop plan are
`Serialize`; the registry stores and serves them.

### 3.3 What is reused, not redefined

* `EngineBuild::of(&InstalledBuild)` and `ModelRef::of_model_files(&ModelFiles, ModelFormat)` are
  one-way projections with no decisions. `Prepared` maps from today's `types::Prepared` by dropping
  its `port`.
* `LaunchSpec` keeps today's command/args/env/cwd/endpoint/files shape (`types.rs:953-984`) with an
  open `EngineKey` and the field named `executable`.
* `SideInputs` (`adapter.rs:29-67`), `Devices`/`HardwareFacts` (`hardware.rs:58-98`), `Backend`,
  `Endpoint`, `LaunchOptions`, `Preset`, `SpecFile` are reused as they are. `Endpoint` and `SpecFile`
  gained `Eq` so a `LaunchSpec` can be compared in tests; no behavior changed.
* The device decision stays `gpuplan`/`devices`; `DeviceSet` is the minimal requested/effective
  projection the registry needs, filled from `GpuPlan` during migration.
* Capability **evidence** stays `caps`: `Tri`, `Fact`, `Evidence`, `Mode`, `plinth-caps.json`. The
  contract does not create a second capability store.

---

## 4. Describe

```rust
struct EngineDescription {
    engine_id: EngineKey,
    version: String,
    backend: Backend,
    commit: Option<String>,
    build_dir: PathBuf,
}
```

No program runs and nothing is written. This is the value the instance file records
(`docs/instances-v1.md` §1.2). `EngineManifest::resolve(library_root)` is the structural half:

* the manifest must pass `check_manifest` (schema, contract, `min_core_version`, trust, paths);
* the build folder and the executable must exist (a missing folder is `NoMatchingBuild`, a missing
  program is `RequiredFileMissing`);
* the architecture must match (empty means unknown and never blocks; a mismatch is
  `NoMatchingBuild`).

`describe` and `resolve` are separate on purpose: a build listing can describe a folder it read, while
a start resolves the manifest against the library and fails structurally before anything is spawned.

---

## 5. Capabilities: declared versus probed

`Capabilities` is the one answer the registry needs to know whether a start is structurally possible
(§9 invariant 5 of `instances-v1.md`):

```rust
struct Capabilities {
    side_inputs: SideInputs,            // projector / draft / PLE; reuse adapter.rs
    extra_args: ExtraArgs,              // Accepted | Refused { why }
    model_formats: FormatSupport,       // Known { formats } | Unknown { why }
    can_run_on: RunOn,                  // Yes | No { reason } | Unknown { why }
}

fn reads(&self, format: ModelFormat) -> Support; // Yes | No { reason } | Unknown { why }
```

Rules:

* **Only `RunOn::No` is structural.** It must name a real structural reason: wrong architecture, no
  package for this card/driver, a format the build cannot read. `Unknown` is a warning; the engine
  decides at start, and nothing is refused for a question Plinth could not answer.
* **Declared versus probed.** The manifest declares the build identity and `accepts_extra_args`; the
  `capabilities` call asks the build itself for formats and the hardware answer, using the evidence
  model that already exists (`caps::Evidence`: engine said > control said > verified > unknown;
  `caps/mod.rs:1-27,151-165`). An unknown never removes a declared fact.
* **No version comparison.** `version` is displayed and recorded; a build that is not the pinned one
  is not refused for that reason (owner principle 2; `README.md` already says other-model checks are
  warnings).
* **`side_inputs` reuses `adapter::SideInputs`** so an engine is not blocked by a projector or draft
  model it does not read. The Host resolves and locks exactly these (`adapter.rs:29-67`,
  `host.rs:620-650`).
* **`extra_args`** is `Accepted` or `Refused { why }`; the person's own arguments go last and win
  (owner principle 4). The existing validator (`types.rs:1114-1230`) refuses an argument that would
  take over a Plinth boundary such as `--port`, `--model`, the alias, the engine UI, `/slots` or
  `/metrics`, auth/TLS/CORS, a model source or the multi-model router. An **inference** value the person
  names (context, batch, threads, Flash Attention, cache type, GPU layers, experts in RAM, draft layers,
  speculative types, devices, projector placement) is the one that runs: the adapter removes Plinth's
  own copy of the same canonical option (all b12971 spellings and both sides of a boolean pair are one
  group, `LLAMA_OVERRIDE_GROUPS`) and appends the person's list, so the command, the plan and the
  estimate agree. A cache word the estimator cannot size is still passed, and the estimate is `Unknown`
  rather than a guessed figure. This is precedence and canonicalization, not a denylist expanded until a
  test stops failing.
* **Formats are tri-state too.** `model_formats` is `FormatSupport::Known { formats }` or
  `FormatSupport::Unknown { why }`; `reads(format)` answers `Support::Yes`, `Support::No { reason }`
  or `Support::Unknown { why }`. Only a proven `No` is `BlockCode::IncompatibleFormat`; `Unknown`
  warns and tries, and a conversion is an explicit prepare outside this contract.

**v1 decision (open question Q3):** the gateway's route capabilities (chat / embeddings /
audio.transcription / audio.speech) are not in §10.1 #6. For 0.1.9 the registry knows the engine kind
and the audio sidecar is the only non-chat engine; a future `Capabilities.routes` addition is listed as
Q3 rather than added now.

---

## 6. Device set

```rust
struct DeviceSet {
    requested: Devices,                 // auto / cpu / card indices; never replaced
    effective: Cards(Vec<usize>) | Unknown,
    why: Option<String>,
}
```

* It is **diagnostics and warnings only**. Nothing computes an estimate from it, and nothing refuses a
  start because of it (§9 invariant 1; the design-gate decision).
* `device_set` may ask the build (`--help`, `--list-devices`), but only through the
  [`ProbeRunner`](#2-the-contract-is-passive-it-never-spawns-or-kills) that Plinth passes to the
  adapter: Plinth runs the program, enforces the timeout and the executable-inside-build rule, and
  returns an unknown on failure. Today's code (`multigpu::read_help_in`, `devices::list_devices_in`)
  is what the runner wraps.
* `device_set_readonly` **never runs a program**. Its default returns
  `DeviceSet::unknown(requested, why)`; an adapter that has a cached answer (what a start wrote down:
  `multigpu::known_help_in`, `devices::known_devices_in`, `devices.rs:212-225`) returns that instead.
* `effective` is the cards that will really run, in probe order, derived from the build's own answers,
  never a guess from `--help` alone (`multigpu.rs:1-30`). When the build cannot be matched to the
  probe, it is `Unknown`, not the requested sum (`devices.rs:37-56`).
* Environment-scoped binding (`CUDA_VISIBLE_DEVICES` for PolyStrata, `HIP_VISIBLE_DEVICES` for a HIP
  build) ends up in the one child's `LaunchSpec.env`, never in Plinth's environment.

---

## 7. Launch: the caller's port, and one prepared plan for many instances

### 7.1 `Prepared` has no port

Today the port is chosen at prepare time in every adapter:

| Place | What it does |
| --- | --- |
| `types.rs:927-940` | `Prepared.port`: "Free loopback port chosen for the backend process" |
| `llama_cpp/mod.rs:254` | `free_port()` inside `prepared_readonly`, stored into `Prepared`; `llama_cpp/mod.rs:465` writes it into `Endpoint` |
| `strata/mod.rs:1354` | `free_port()` inside `prepared_readonly` |
| `polystrata/mod.rs:787` | `free_port()` inside `prepared_readonly` |
| `basalt/mod.rs:1290,1849` | `free_port()` in the prepare and the read-only prepare |
| `update/smoke.rs:190` | a start-up test picks a port for its own probe (not an adapter prepare, but the same shape) |

Consequence today: a prepared plan is tied to one port; a port collision forces a re-prepare; two
instances cannot share a prepared value. The contract fixes the shape:

```rust
fn launch(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts, port: u16)
    -> ContractResult<LaunchSpec>;
```

`Prepared` holds build, model, options, artifacts and fingerprint — no port. `launch` is `&self` and
`&Prepared`, so one value launches twice at two ports. The returned `LaunchSpec.endpoint.port` must be
exactly `port`; `LaunchSpec::validate(build_dir, port)` enforces it and returns the **canonical
program path**, which is the path the registry must spawn.

A `launch` that fails (a missing prepared artifact, an unusable prepared value) returns
`ContractError::Blocked` or `ContractError::Failed`; **no child is started**, the supervisor releases
the port reservation, and the error is kept verbatim. This is not an estimate gate: memory, fit, cards
and model family never produce an error here.

### 7.2 The spec

`LaunchSpec` is today's shape with an open key:

```rust
struct LaunchSpec {
    engine_id: EngineKey,
    executable: PathBuf,          // absolute, inside the verified build folder
    args: Vec<String>,            // argv, no shell
    env: BTreeMap<String, String>,// this child only
    cwd: PathBuf,
    endpoint: Endpoint,           // port, health path, alias
    files: Vec<SpecFile>,         // small run-folder files (run config JSON)
}
```

* The person's `options.extra_args` go **last**, verbatim, one argv element each, when
  `Capabilities.extra_args` accepts them. Today llama.cpp already does this
  (`llama_cpp/mod.rs:896-899`), and Strata and PolyStrata append their own user args at the end of
  their argument builders (`strata/mod.rs:1436,1469`, `polystrata/mod.rs:855`). Basalt refuses them
  whole because it starts from a generated config file (`basalt/mod.rs:1608-1612`), which is exactly
  `ExtraArgs::Refused { why }`; the registry must refuse an instance that asks for them, not drop
  them silently.
* `files` may contain `{run_dir}` (`types::RUN_DIR`); the registry resolves it and writes the files
  before the spawn, exactly as the supervisor does (`supervisor.rs:783-801`).
* `cwd` and `env` are per child; no `set_var`, no `current_dir` on Plinth.

### 7.3 Pre-spawn checks

The contract's own structural checks are the build folder/program (`EngineManifest::resolve`, which
canonicalizes the build folder and refuses a junction/relative path that resolves outside the library),
the model format (`Capabilities.reads` + the requested `ModelRef.format`), an untrusted or
incompatible manifest, a `RunOn::No`, or a launch spec that fails `validate` (which returns the
canonical program path to spawn). The model resolver in
the registry adds the model-side structural blocks (the file is missing, its content is not the
recorded hash, the alias is taken, a previous cleanup is stuck — `docs/instances-v1.md` §1.3, §9
invariant 5). Nothing about memory, fit, cards or family is a block.

---

## 8. Health

```rust
struct Health {
    state: Ready | Loading | Refused(EngineError),
    path: String,                 // the manifest's health_path, on the instance's port
    ready_timeout: Duration,      // how long Loading may last (default 1800 s)
    warmup: Option<Warmup>,       // path + max_tokens; the supervisor sends it before publishing
}
```

* **One probe per call.** Each `health(spec)` asks the assigned loopback endpoint exactly once and
  returns what it saw; it does not loop, wait or retry. The supervisor repeats the calls and owns the
  overall `ready_timeout`, the port ownership check, the warm-up and publishing.
* `Ready` and `Loading` are the poll's two answers; `Refused` carries the engine's own text
  (`EngineError { message, exit_code, log }`). A 503 while the model loads is `Loading`; a 503 with
  the engine's refusal sentence is `Refused`.
* **`Ready` is exactly what the probe saw: the engine says it is ready.** It promises nothing about
  the warm-up. The supervisor owns the rest: it checks that the port is this instance's, sends the
  declared warm-up, and only then publishes the route. A warm-up refusal is `Refused(engine text)`, and
  the route is never published.
* Readiness and liveness are separate in the registry (`instances-v1.md` §4.5): the contract answers
  readiness; the job object/process group answers liveness. A process that is alive but wedged is not
  published as ready.
* **The "answered /health but refuses the first request" case** is `warmup`. Basalt does exactly this:
  `/health` answers before the model is loaded and the first request returns its own 503/budget line
  (`adapter.rs:243-251`, `host.rs:717-737`). The supervisor sends the declared warm-up and turns a
  refusal into `Refused(engine text)`; the engine is stopped, not published.
* The default deadline is today's `DEFAULT_READY_TIMEOUT` 1800 s (`supervisor.rs:124`); an engine may
  return a different one, but the registry's policy is the owner of the wait.

---

## 9. Stop

```rust
struct StopPlan { request: StopRequest, deadline: Duration }
enum StopRequest { Http { method, path, body }, Stdin { line } }
```

`stop(spec)` returns `None` when the engine has no graceful request (today none of the four does; the
supervisor always kills) or `Some(StopPlan)` when there is one. **Plinth** performs the request, waits
`deadline`, then kills the whole tree with the job object/process group. The contract never sends the
request and never kills.

`StopRequest::Stdin` requires the registry's runner to keep the child's stdin **piped**. Today the
supervisor starts every engine with `Stdio::null()`; a `Stdin` plan is therefore not usable until the
runner changes that. v1 provides `None` for the four engines and HTTP for the audio host; `Stdin` is
reserved for an engine that needs it, and the registry must not return it without a piped stdin.

The registry reports which path was used (graceful or kill) and keeps the engine's log. A stopped
instance never touches another instance's tree; a `CleanupStuck` on one alias does not block another
(`instances-v1.md` §8).

---

## 10. Manifest, versioning and trust

### 10.1 The file

The manifest is a JSON file (or an in-code value) with the repo convention `"schema": 1` plus
`"contract"` and `min_core_version`:

| Field | Meaning |
| --- | --- |
| `schema` | `1`; a newer file is refused, never guessed at (`ManifestSchemaUnsupported`) |
| `contract` | `plinth.engine/v1` (or a newer minor) |
| `min_core_version` | the oldest Plinth that understands every field; compared with the core's version |
| `engine_id` | stable `EngineKey` |
| `version` | the build's tag (`b12971`), display only; never a capability gate |
| `backend` | `Backend` (cpu/vulkan/cuda12/cuda13/hip.../sycl) |
| `build_dir` | library-relative folder (absolute only for a built-in test double) |
| `executable` | program, relative to `build_dir`; resolved and checked inside it |
| `health_path` | readiness path (`/health` today) |
| `accepts_extra_args` | whether the person's own arguments are safe for this build |
| `toolchain`, `arch` | `msvc`/`gnu`/`python`, `x86_64`/`aarch64`; empty = unknown, never blocks |

`trust` is **not** in the file. It is a loader-side [`ManifestTrust`]: `BuiltIn` (compiled in),
`Bundled { key_id }` (a bundle whose signature was verified) or `External` (default when a file is
read). `check_manifest` refuses `External`. A file that writes a trust field is ignored by serde and
still External.

### 10.2 Version rules

* Contract major must be 1; another major is `ContractUnsupported`. A newer minor is accepted; serde
  ignores unknown fields, and `min_core_version` protects the writer.
* `min_core_version > core` is `MinCoreVersion` with both versions in the sentence. **A core upgrade
  never silently breaks an old manifest**: old manifests have a lower `min_core_version` and keep
  loading. An old core refuses a newer manifest instead of half-loading it.
* The engine's own `version` is never compared for compatibility (verified ≠ only allowed).
* Manifest `schema` is the file format; `contract` is the engine API; the engine version is the build.
  Three different things, never conflated.

### 10.3 Trust and the three levels

**0.2.0 loads built-in, signed descriptions only.** `ManifestTrust::External` is
`UntrustedManifest`, full stop. `Bundled { key_id }` is allowed by the type; the signature scheme and
key rotation are Q2. The built-in manifests are code constants in this release, covered by the
application signature. Because trust is never read from the file, a manifest cannot promote itself:
the loader sets it after it has the bytes in hand, and a built-in constant is the only other source.

The three levels, and what actually ships:

| Level | What it means here | 0.2.0 |
| --- | --- | --- |
| **Manifest** | a signed **build description**: data only. It cannot name code, a command line, an env var or a URL, because the contract never spawns and the code that builds a `LaunchSpec` is Plinth's. | Ships for every engine |
| **Adapter** | Rust code implementing `Engine` for an engine whose launch needs engine-specific arguments (the four today), or a built-in generic launcher (the audio host, the fake). | Ships: llama.cpp first, then Strata, PolyStrata, Basalt; audio host |
| **Native** | an engine linked into Plinth as a library. | **Does not ship.** There is no manifest field that selects it; a future version would add one only with a core that supports it |

Because a manifest is data and the code is built in, the Manifest level is not a code-loading
mechanism. That is deliberate: it removes the only way a manifest could run something.

---

## 11. Error model

Three things, never mixed:

| Kind | Type | When | What the person sees |
| --- | --- | --- | --- |
| **Structural block** | `StructuralBlock { code, message }` | Only a structural impossibility. The contract emits the build/format/launch ones (no matching build/hardware/arch, incompatible format, untrusted/incompatible manifest, executable outside the build, an invalid launch spec); the registry's model resolver emits the model-side ones (file missing, hash mismatch, corrupt package, alias taken, cleanup stuck) with the same vocabulary | One sentence naming the file/build/format; nothing was started |
| **Engine failure** | `EngineError { message, exit_code, log }` | The engine refused, exited or wrote its own line | The engine's line **verbatim**, its exit code, and where the whole log is |
| **Warning** (not an error) | `DeviceSet.why`, `RunOn::Unknown { why }`, `ExtraArgs::Refused { why }`, the estimator/fit report outside the contract | Estimates, unknown probes, a card the engine will not use, a family not verified, preparing needed | A remark; **never a refusal** |

There is **no contract variant that means "probably out of memory"**, no `not_enough_vram`, no
`ram_floor`, no `estimate_unavailable` from the contract. `fit.rs`'s codes stay display/warning
vocabulary for Plinth; per the design-gate decision, even request-driven auto-load may not refuse on
them. `EngineError.message` is what the engine wrote (`error::last_engine_error_line`,
`error.rs:189-210`, already finds it); Plinth does not translate it.

`ContractError` is only `Blocked(StructuralBlock)` or `Failed(EngineError)`. The registry maps it to its
own state; 0.1.x callers keep `crate::Error` unchanged during migration.

The structural list in §9 invariant 5 of `instances-v1.md` also names registry-side blocks (the alias
is taken, the previous cleanup is stuck, a conversion is needed). Those stay in the registry; the
contract's `BlockCode` only covers the engine-side ones.

---

## 12. Values, not globals: what breaks two instances today

This section is for DeepSeek酱 and is a **deliverable**, not commentary. The contract fixes the shape;
the registry migration must remove the following. "Breaks two values for one engine id" means two
`EngineHost`/adapter objects in one process cannot both be correct because the state below is
single-valued.

### 12.1 Process-global state that is single-instance by construction

| Location | State | Why it breaks two instances | Contract replacement |
| --- | --- | --- | --- |
| `supervisor.rs:106` | `type Current = Arc<Mutex<Option<Instance>>>` | One resident engine; the second start is `AlreadyRunning` (`supervisor.rs:257-330`) | The registry owns one runner per alias; the contract has no instance slot |
| `supervisor.rs:140,153` | `current`, `stop_request: StdMutex<Option<(String, watch::Sender<bool>)>>` | The stop request slot names exactly one instance; a stale id is ignored, but there is no second slot | Per-instance handle in the registry |
| `host.rs:75` | `last_switch: Mutex<Option<Restart>>` | One "what to restart" for the whole host | Per alias |
| `host.rs:77` | `running: Arc<Mutex<Option<RunInfo>>>` | One published model | Per alias |
| `host.rs:79-85` | `running_tx` / `_running_keep` / `publish` | One monitor stream | Per alias (or a per-alias field in the event) |
| `host.rs:89` | `op: tokio::sync::Mutex<()>` | One operation lock for **all** starts/stops/switches; a 30-minute load blocks stopping another model | One lock per alias; a short library-wide lock only for file writes (§1.4 of the instance design) |
| `host.rs:229` | `static NEXT_GENERATION: AtomicU64` | Deliberately process-global: a generation must be unique across instances so a stale event cannot be confused | Keep global; it is a sequence, not an instance owner |
| `gateway/mod.rs:193` | `backend: RwLock<Option<ActiveBackend>>` | One forwarded backend; `set_backend(None)` before a stop erases the other instance's route | `set_backend_for(alias, ...)` / `clear(alias)` |
| `gateway/mod.rs:218-219` | `in_flight: AtomicU64`, `last_activity: Mutex<Instant>` | One in-flight count and one idle timer for the whole gateway | Per alias |
| `gateway/mod.rs:206-207` | `metrics`, `management` | One sampler and one management hook; the sampler's pid source is one `Vec<u32>` | Per-alias pid sets; one sampler may serve all |
| `metrics/mod.rs:182,288` | `pid_source: Mutex<Option<Arc<Fn() -> Vec<u32>>>>` | One pid source; the sampler attributes all CPU/VRAM to it | Per-alias pid sets |
| `autoload.rs:187` | `Flight` (one load in flight) | One loading model for the host; a second alias waits on it | Per alias |

`gateway.listen`, `security`, `local_token`, `challenges`, `refuse_remote`, `shutdown_hook` and
`admin` are gateway-wide by nature and do not break instances; they stay single. `host.gates` and
`supervisor.gates` are test pause points, not production state.

### 12.2 Global caches and statics in adapter code

These are process-global but **keyed by the build file/model**, so two values for the same engine id
are usually safe. They must still be named, because a per-instance registry must not assume they are
per instance:

| Location | State | Key | Assessment |
| --- | --- | --- | --- |
| `caps/probe.rs:178-180` | `SEEN: OnceLock<Mutex<HashMap<(PathBuf,u64,u64), Seen>>>` | exe path + size + mtime | Same build shares one answer (correct); different builds never collide. Process-wide cache, not an instance owner |
| `caps/probe.rs:544-546` | `native_seen(): OnceLock<Mutex<HashMap<String, NativeReport>>>` | python/control/pack key | Same; a probe answer is per file, not per instance |
| `multigpu.rs:586-588` | `cache(): OnceLock<Mutex<HashMap<Key, HelpFlags>>>` | exe path + size + mtime | Same build shares; safe across instances of one build |
| `multigpu.rs:776-778` | `split_cache(): OnceLock<Mutex<HashMap<Key, bool>>>` | exe key | Same |
| `devices.rs:227-229` | `cache(): OnceLock<Mutex<HashMap<Key, Vec<BackendDevice>>>>` | exe key | Same |
| `mtp.rs:822-825` | `jobs(): OnceLock<Mutex<HashMap<String, &'static str>>>` | canonical file path | Deliberate process-wide upgrade lock: two instances reading the same file are allowed, but an upgrade must not overlap a start. Keep |
| `modelmeta.rs` | `plinth.model.json.lock` sidecar (no process static) | model folder | Cross-process lock held across the read-change-validate-replace; per folder, so unrelated models do not wait; no per-instance state |
| `appcontrol.rs:75` | `STATE: OnceLock<SmartAppControl>` | machine policy | Global by nature |
| `assets.rs:418` | `RT: OnceLock<tokio::runtime::Runtime>` | process | A shared runtime for blocking helpers; not an instance owner |
| `download.rs:88` | `rt: OnceLock<Runtime>` | per downloader value | Per value already; no global |
| `gguf.rs:22` | `DIGEST: OnceLock<String>` | code digest | Immutable build-time constant |
| `basalt/mtp.rs:35`, `basalt/requant.rs:44` | code digests | code | Immutable |
| `update/github.rs:40` | `RT: OnceLock<Runtime>` | process | Update client, not engine state |
| `nvml.rs` test `ENV_LOCK` | `Mutex<()>` | tests only | `#[cfg(all(test, windows))]`; production has no `set_var` |

**Rule for the migration:** an `Engine` value may own immutable configuration (library path, build
list, downloader); it may not own an instance slot, an operation lock, a current run, a current port,
a current backend or a current pid set. Everything in §12.1 moves to the registry keyed by alias.

### 12.3 Requirements on the registry's runner

These are the contract-side rules the registry must honour; they are listed here because they are not
visible from the trait signature alone:

* **Trust comes from the loader.** A manifest read from a file is `ManifestTrust::External` until the
  loader sets `BuiltIn`/`Bundled` after verifying it. Never copy a trust value out of the JSON.
* **A failed `launch` starts no child.** The runner releases the port reservation it made for the
  attempt and carries the `ContractError` text unchanged.
* **Spawn the canonical program `LaunchSpec::validate` returned**, not `LaunchSpec.executable`.
* **`device_set` may probe only through the `ProbeRunner` passed to the adapter.** The runner owns the
  executable-inside-build check, the timeout and the per-child environment. `device_set_readonly` must
  never reach it.
* **A `StopRequest::Stdin` plan needs a piped child stdin.** The current supervisor starts every engine
  with `Stdio::null()` (`supervisor.rs:322`), so a `Stdin` plan is only usable after the runner keeps the
  pipe. v1 engines return `None` or an HTTP request; treat `Stdin` as reserved until then.
* **The warm-up is the registry's step.** `health` returns `Ready` from `/health` only; the route is
  published after the declared warm-up succeeds, and a warm-up refusal is `Refused(engine text)`.

---

## 13. Today's four engines on PEC v1

All four fit the passive contract (describe → capabilities → device set → launch → health → stop).
What differs is how much of the launch is engine-specific, and where the current shape does not fit.

| Engine | Process tree | Model | Launch | Health | Devices | Stop | Preparation |
| --- | --- | --- | --- | --- | --- | --- | --- |
| llama.cpp | one process | GGUF in place + `--mmproj`/`-md` | `llama-server` args | `/health` | `--device` list, CUDA order | kill today | none |
| Strata | Python control + engine | `.strata` pack + companions, or derived GGUF | Python control server + run config JSON | `/health` | native one card; GGUF `--gpu`/`--layer-split` | kill today | GGUF conversion, tokenizer |
| PolyStrata | Python control + engine | GGUF + tokenizer | Python control server + run config JSON | `/health` | no device flag; `CUDA_VISIBLE_DEVICES` | kill today | tokenizer rebuild |
| Basalt | one service (helpers possible) | `.basalt` pack | `basalt serve --config` | `/health` before model; first request can refuse | one card in config | kill today | pack conversion/requant; extra args refused |

### 13.1 llama.cpp — the reference adapter

Fits cleanly. It is the first migration (`llama_cpp/mod.rs:110-253`, launch at `:432-470`).

Edges:

1. **Port at prepare** (`llama_cpp/mod.rs:254`, `:465`): moves to the `port` argument.
2. **Side inputs**: `--mmproj` and `-md` are resolved and locked (`adapter.rs:29-67`); `Capabilities.side_inputs`
   carries which the launch reads, `ModelRef.companions` carries the files.
3. **Device binding**: `--device CUDA<n>` comes from the build's `--list-devices` matched to the probe
   (`devices.rs:142-202`); `DeviceSet.effective` is probe indices, and the backend ids stay in the
   adapter's `LaunchSpec.args`/`env`. `device_set_readonly` must use `known_devices_in`, not run the
   build.
4. No warm-up: `/health` is the whole answer.

#### 13.1a The phase 2a bridge (`llama_cpp::bridge`)

The first implementation of the contract for a real engine is an **additional** value beside the
0.1.x adapter, not a rewrite. `LlamaCppEngine` owns a `LlamaCppAdapter`, a built-in
`EngineManifest`, and optionally the registry's `ProbeRunner`. It calls these existing functions:

| Contract answer | Existing code the bridge calls |
| --- | --- |
| `manifest` | `manifest_for(&InstalledBuild)`: `EngineBuild`-equivalent values, absolute build folder, executable relative to it, `trust = BuiltIn`, `min_core_version = core_version()` |
| prepared conversion | `ModelRef` → `ModelFiles` (`gguf::read_facts` reads the header only), `EngineBuild` → `InstalledBuild` (`bin_dir` = executable's folder, `mode = Referenced`, no components), caller's `port` into the private `types::Prepared` |
| `capabilities` | `EngineAdapter::probe_support`, `SideInputs::for_engine(LlamaCpp)`, a fixed `Gguf` format answer and `ExtraArgs::Accepted`; `Unsupported` becomes `RunOn::No`, every other level is `Yes` |
| `device_set` | optional `ProbeRunner` runs `--help` and `--list-devices`; `multigpu::parse_help` and `devices::parse_list_devices` read them; `multigpu::remember_help_answer` / `devices::remember_devices_answer` write the same answer files a start writes; `LlamaCppAdapter::plan_with(..., false)` then builds the plan without running anything |
| `device_set_readonly` | the same `plan_with(..., false)` against answers already on disk; no runner call |
| `launch` | `EngineAdapter::launch_spec_preview` → `plan_with(..., false)` → `launch_spec_bound`; `build_args_on` and `device_args` are the 0.1.x argument and `CUDA_DEVICE_ORDER` code; the port is the caller's argument |
| `health` | one GET of `/health`: 2xx `Ready`, 503 `Loading`, another status `Refused` with the body, connection error `Loading` |
| `stop` | `None`; the pinned llama-server builds have no graceful request, so Plinth kills the job tree |

The ignored `contract_llama.rs` test is the end-to-end proof: one `Prepared` value, two caller ports,
two servers, one chat each, stop one and check the other still answers, then stop both and check the
ports. It is gated on `PLINTH_LLAMA_BUILD` and `PLINTH_LLAMA_GGUF` and is ignored in CI.

What does **not** fit cleanly, in today's code:

1. **`launch` cannot use `launch_spec`.** `LlamaCppAdapter::launch_spec` calls `plan_with(..., true)`,
   which runs `--help` and `--list-devices`. The contract allows a build program only through
   `device_set`'s `ProbeRunner`, so the bridge uses the preview path. A `launch` that follows a
   `device_set` in the same process/build folder gets the same `--device` line; a `launch` with no
   probe behind it passes no `--device` and llama.cpp chooses every card it sees. That is honest
   (`DeviceSet` says `Unknown`), but it is not the same device decision a 0.1.x start would make.
   The instance start path (`manage::prepare_launch`) therefore builds the bridge with
   [`contract::runner::ProcessProbeRunner`](../crates/plinth-engines/src/contract/runner.rs), and a
   definition that names its own cards (`launch.devices: "0"`, never `auto`) has the build asked
   **before** its spec is built: the answers are written into the same per-build cache a start writes
   (`plinth-gpu-help-*.json`, `plinth-devices-*.json`), so the argv carries `--device CUDA<n>` for the
   card the record names. The build is asked once per build file, also when it answers nothing; a build
   that cannot answer still starts (no `--device`, and the log line names the unknown answer and the
   argv it used), and the requested cards are never quietly replaced by `auto`.
2. **`Prepared.port` still exists in `types.rs`.** The bridge must construct a private
   `types::Prepared` per `launch` call to reuse the adapter; the contract value itself stays port-free.
   This is the projection the later migration removes.
3. **`LaunchSpec` has no plan notes or probe list.** `launch_spec_preview` returns `probes` and the
   `GpuPlan` carries `notes`/`assumed`; the bridge drops them. They are diagnostics, so they stay in
   the adapter API (`explain_launch`, `gpu_plan`) and are not part of the minimal contract surface.
4. **`EngineBuild` loses `bin_dir` and `components`.** The bridge reconstructs `bin_dir` from the
   executable and leaves components empty, which is enough for llama-server. Strata/PolyStrata need
   the Python/control components; their migration needs a richer projection or keeps the adapter's
   own build value.
5. **`capabilities.can_run_on` is a hardware answer, not an installed-build answer.**
   `probe_support` comes from the hardware/catalog choice; a CPU-only installed build on a CUDA PC can
   still get `RunOn::Yes`. The build's backend is carried in `manifest`/`launch`; a future capability
   probe that names the installed build can tighten this without changing the tri-state rule (only
   `No` blocks).
6. **`device_set` writes probe answers into the build folder.** That is the existing preview cache
   (`plinth-gpu-help-*.json`, `plinth-devices-*.json`), not a new format; a read-only build folder
   only means the next process asks again. The in-process cache still serves the current launch.
7. **Health's 503 is one meaning.** A 503 is `Loading`; a load that failed is observed by the
   registry's job watcher (the process exits) or by a later status, not by a `Refused` invented from a
   loading answer. This matches today's supervisor.


### 13.2 Strata — two processes, a pack, and a config file

Fits the lifecycle, not the "one model file" intuition:

* **Two-level tree**: the launch is a Python control server (`control.rs:341-372`) which starts the
  engine; the registry's job/process-group leader is the Python process and the engine child joins
  the same tree. Plinth owns the tree; the contract only describes the root.
* **The model is not one file**: a native pack has companions (tokenizer, PLE, vision, MTP). `ModelRef`
  carries files + companions; pairing and caps validation stay in the adapter (`caps::PackCaps`,
  `caps/mod.rs:489-570`).
* **The launch writes files**: the run config JSON is a `SpecFile` with `{run_dir}` today
  (`types.rs:985-1021`, `control.rs:341-372`). The registry writes it; the contract's `LaunchSpec.files`
  is the same shape.
* **Two routes**: native `.strata` and GGUF-derived differ in flags and may convert. `ModelFormat`
  distinguishes the native pack; the derived route is a preparation output. Whether `ModelRef` needs a
  `route` field is Q6.
* **Capabilities are the richest**: vision/PLE/MTP quirks stay in `caps::Cap`; PEC's four (actually
  §10.1 #6) fields do not replace them.

### 13.3 PolyStrata — control server, no device flag, a RAM floor

Fits; edges:

* same two-process control-server shape (`polystrata/mod.rs:568-836`); port at `:787` moves out.
* **no device flag**: it spreads with `--layer-split auto` over every CUDA device the process sees, so
  the binding is `CUDA_VISIBLE_DEVICES` (`gpuplan.rs` env; `polystrata/mod.rs:838-905`). The env goes
  in `LaunchSpec.env` for that child; `DeviceSet.effective` is the process-scoped set or `Unknown`.
* **tokenizer artifact** (`polystrata/mod.rs:780-797`) is a prepared file, not a model companion; it is
  `Prepared.artifacts`, outside the contract's preparation (0.1.9 does not prepare).
* **the free-RAM floor** (`fit.rs:48`, note at `fit.rs:650-700`) is a warning/estimate, never a gate.

### 13.4 Basalt — one service, one card, a late refusal

Fits; edges:

* **`/health` before the model is usable**: the engine answers health and refuses the first request
  with its own 503/budget line (`adapter.rs:243-251`, `host.rs:717-737`). `Health.warmup` declares the
  tiny request; the registry turns the refusal into `Refused(engine text)`.
* **one card**: the config names one GPU (`basalt/mod.rs:2040-2058`); `DeviceSet` says one effective
  card and which cards stay idle. Multi-GPU is a future engine capability, not a Plinth guess.
* **conversion/requant** is preparation, outside this contract (`basalt/mod.rs:1510-1600`,
  `requant.rs`); `launch` never converts.
* **resident budget** is the engine's own (0.1.6 removed Plinth's guess); the contract adds no budget.
* **extra arguments are refused whole** (`basalt/mod.rs:1608-1612`): the launch is a generated config,
  not an argv line. `Capabilities.extra_args` must say `Refused`, and the registry must refuse an
  instance that asks for them instead of dropping them.
* **two port-at-prepare sites** (`basalt/mod.rs:1290,1849`) move to the parameter.

### 13.5 What does not fit all four

1. **`EngineId` is a closed enum** (`types.rs:15-20`); the audio sidecar needs a key. `EngineKey`
   replaces it at the contract boundary; the four map losslessly.
2. **`InstalledBuild` embeds `BuildRef { engine: EngineId, ... }`** (`types.rs:271-288`); an audio host
   has no such record. `EngineBuild` is the contract's open build identity.
3. **`Prepared` carries a port** (`types.rs:927-940`); the contract's `Prepared` removes it.
4. **`Supervisor` is single-instance** (`supervisor.rs:106`); its per-instance mechanics are right, its
   global slot is not.
5. **`ActiveBackend` is one backend** (`gateway/mod.rs:165-193`); the gateway needs a table.
6. **Model locks and `InputIdentity` are outside the contract** (`mtp.rs:872-915`,
   `types.rs:867-890`): the registry takes them around the launch and holds them until the tree is
   empty. Q1.
7. **`caps::Cap` is Strata-shaped**; PEC's capability fields are smaller and coexist with it.

---

## 14. The audio sidecar (`plinth-audio-host`)

A separate executable wrapping sherpa-onnx, with:

* `POST /v1/audio/transcriptions` (OpenAI-compatible);
* `GET /health` (readiness: the model is loaded; liveness: the registry's job/process group).

It fits without a new lifecycle because it is just another build with a manifest:

| Part | Audio host |
| --- | --- |
| manifest | `engine_id: plinth_audio`, `version`, `backend: cpu`, a library-relative build dir + executable, `health_path: /health`, `accepts_extra_args` (the sidecar's own few), `toolchain`/`arch` |
| describe | the same build facts; no program run |
| capabilities | `model_formats: Known([SherpaOnnx])` (a proven No for GGUF/Strata/Basalt); `side_inputs: NONE`; `can_run_on` Yes for the host arch; extra args Accepted/Refused by the sidecar's own parser |
| device_set | `Devices::Cpu`; `Cards([])` or `Unknown` if the sidecar ever uses a GPU, with the reason; never a gate |
| launch | model folder as `ModelRef.files[0]`, the caller's port, the helper's args; no chat |
| health | `/health`; a tiny decode is part of readiness, so no warm-up; `Ready` only when the model is loaded |
| stop | `Some(Http { POST /shutdown })` or `None`; the registry kills the tree |
| model | a folder, not a GGUF; `ModelFormat::SherpaOnnx`; a GGUF engine refuses it structurally and vice versa |

What differs, and why it still fits: no tokens, no context, no chat, a folder-shaped model. None of
those is in the contract as a token/chat assumption; `ModelRef` allows a directory, `capabilities`
answers formats, and the health/stop/launch values are the same. The gateway routes by its own table
(the contract's route capabilities are Q3).

The fake engine is the stand-in for this part: it serves the same `/v1/audio/transcriptions` with fixed
bytes, so the registry and gateway tests cover the audio route before sherpa-onnx lands.

---

## 15. Migration: no behavior change for 0.1.x users

### Phase 1 — this pull request (design + skeleton)

* New module `crates/plinth-engines/src/contract/` (trait, values, manifest/version rules), the fake
  value (`contract/fake.rs`) and its helper binary (`src/bin/plinth_fake_engine.rs`).
* `lib.rs` gets one `pub mod contract;`.
* Existing code changes are additive and tiny: `SideInputs` gains `Serialize`/`Deserialize`,
  `Endpoint`/`SpecFile` gain `Eq` so a `LaunchSpec` can be compared, `Cargo.toml` adds `semver` (already
  in the lock through Tauri). No behavior changes.
* The fake suite runs in CI on Windows and Linux (`--test contract_v1`, new step in both workflow
  files). It uses loopback and a helper process, no GPU, no model, no engine build.
* **No existing code calls the contract.** The four adapters, `supervisor`, `gateway`, `host`, `caps`,
  `devices`, `gpuplan` are untouched. Behavior for 0.1.x is identical by construction.

### Phase 2 — the compatibility shim (still no behavior change)

* `contract::bridge`: implement `Engine` for today's `EngineAdapter` + `EngineHost` values:
  * `describe` ← `InstalledBuild` (`EngineBuild::of`);
  * `capabilities` ← `probe_support`/`caps`/`side_inputs`/the argument validator;
  * `device_set`/`device_set_readonly` ← `gpu_plan` / the known-help path;
  * `launch` ← today's `prepare`/`Prepared` minus `port`, plus the caller's port into `LaunchSpec`;
  * `health` ← the `/health` poll + `warm_up` (a future that performs the probe, not a process owner);
  * `stop` ← `None` for the four (Plinth kills), or a graceful request where one exists later.
* The bridge is opt-in; `EngineHost` keeps its current paths. The existing `EngineAdapter` is not
  modified.
* `check_manifest` runs on the built-in manifest table at startup; `External` is refused.

### Phase 3 — the registry and the runner (DeepSeek酱)

* The per-instance runner (job object/process group, run folder, pid set, exit watcher) replaces the
  single `Supervisor` slot; `Supervisor` becomes a facade over one runner for the CLI/desktop.
* The gateway gets `set_backend_for(alias, ...)` and a routing table; the access log becomes one
  gateway-wide file with an `alias` field (§11 Q8).
* The per-alias operation lock replaces `host.op`; the per-alias pid set replaces the metrics pid
  source. §12.1 is the checklist.

### Phase 4 — migrate the engines

* llama.cpp implements `Engine` directly (the reference). Strata, PolyStrata and Basalt follow; the
  shim delegates to the migrated ones and serves the rest.
* Each migration is expected to be invisible to users: same builds, same arguments, same logs. The
  visible changes are the port parameter (no re-prepare on a collision) and the stop plan (a log line
  saying graceful or kill).
* Remove `Prepared.port` from `types.rs` and every adapter's `free_port()` site (§7.1). That is the
  first unavoidable edit to existing code; it lands only after the registry owns ports, so 0.1.x's
  single-instance path keeps a port by constructing it at launch time.

### Phase 5 — remove the single-instance shape

* Delete `supervisor.rs:106` and `gateway/mod.rs:193`; remove the bridge; update ADR 0002's supervisor
  paragraph and `docs/roadmap.md`.

### Guarantees

* Phase 1 and 2 add code; no existing call path changes. `EngineAdapter`, `caps` records,
  `plinth-caps.json`, `engine.json`, device caches and derived folders keep their formats.
* A user can stay on 0.1.x while 0.2.0 is built; the old entry points work until phase 5.
* Rolling back phase 1 is deleting the module, the bin, the test and the `pub mod` line.

---

## 16. Contract test suite and the fake engine

The suite is `crates/plinth-engines/tests/contract_v1.rs`; it follows the shape §10 makes possible:

```text
manifest loads (check_manifest_here)
  → describe(build): id, version, backend, commit, build_dir
  → capabilities(build, hw): formats, side inputs, extra args, can_run_on (Unknown never blocks)
  → device_set(prepared, hw) and device_set_readonly: requested/effective/why, no gate
  → launch(prepared, preset, hw, port) -> Result: the caller's port, absolute executable inside the
    build, extra args last; an error starts nothing and releases the port
  → a second launch from the SAME prepared at another port (no re-prepare, no mutation)
  → Plinth's part: start the LaunchSpec (this file emulates it with Command)
  → health(spec): Loading → Ready; a refusal is Refused(engine text)
  → one streaming chat request; one audio request
  → stop(spec): Some(StopPlan) performed by the test, or None → kill; the process is gone
  → the port is bindable again
```

Executable today against the fake helper:

* the full shape above;
* two instances from one `Prepared`, one stopped, the other still answers;
* `Loading` then `Ready`, and an unhealthy engine's own sentence as `Refused`;
* `/health` answers `Ready` while the warm-up is refused: the test sends the declared warm-up, gets the
  engine's own 503 text, and never sets its publish flag;
* a failed `launch` (a missing prepared program) is a `ContractError::Blocked` with
  `RequiredFileMissing`, and no spec is produced;
* capabilities tri-state (`Support::Yes`/`No`/`Unknown`), extra-args refusal, device-set unknown, the
  public values serialize;
* a manifest of another schema/contract/newer core/external trust is refused with a sentence (a JSON
  file that claims `built_in` is still External), `resolve` checks the folder/program/arch and keeps a
  relative build inside the library, `validate` returns the canonical program path, and a `LaunchSpec`
  with a relative/outside program or the wrong port is refused.

Outlined `#[ignore]` cases for phase 2:

* the llama.cpp reference adapter (real build, real model);
* the audio sidecar (`plinth-audio-host`, sherpa-onnx);
* the registry's dual-instance isolation (the registry owns the runner).

What the fake deliberately does not prove: real GPU binding, real model loading, real engine error
wording, and process-tree cleanup (the test emulates Plinth's kill; the registry's runner proves the
job object/process group). The fake warm-up test checks the 503 and the engine's text with a local
`published` flag; the real "route never published, resources released, the other instance keeps
serving" check is the registry's acceptance case, next to the ignored
`pec_v1_registry_dual_instance_isolation` outline (DeepSeek酱). DeepSeek's registry tests can use
`FakeEngine` and `plinth_fake_engine`/`PLINTH_FAKE_ENGINE` for routing, capability gating,
loading/refused states, two instances and stop plans, without a GPU or a model.

---

## 17. Open questions

1. **Model locks and `InputIdentity`**: the registry takes `mtp::lock_paths` around the launch and holds
   them until the tree is empty. Should the contract carry an opaque lock token, or is this purely the
   runner's business? *v1: runner; no contract type.*
2. **Signature scheme for `Bundled` manifests**: key, location, rotation, whether a bundled manifest may
   update without an app update. *v1: `BuiltIn` only; the type allows `Bundled`.*
3. **Route capabilities**: §10.1 #6 has no chat/embeddings/audio field. For 0.1.9 the registry knows
   the engine kind and the audio sidecar is the only non-chat engine. Should a later `Capabilities`
   addition declare routes, or should the gateway probe `/v1/models`/404? *v1: no field; Q for 0.2.0.*
4. **Port allocation (closed in round 2).** Main today: `supervisor::free_port()` binds
   `127.0.0.1:0`, reads the port and drops the listener (`supervisor.rs:33-36`); the engine binds that
   port itself. A bind failure is the engine's exit, and `classify_start_failure` maps
   "address already in use" to `StartPortInUse` (`error.rs:198-205`); the start fails and the host
   retries only when `retry_launch` returns a new spec (`host.rs:678-712`), which does not change the
   port. `Supervisor::stop` waits up to 5 s for the listener to stop accepting (`supervisor.rs:521-528`).
   0.1.9 adds the registry's `PortRegistry` reservation and the OS ownership proof before publishing
   (`instances-v1.md` §3), releases the reservation on a failed launch or a stop, and retries a fresh
   candidate on `StartPortInUse`; engines never choose a port. This is the rule, not an open question.
5. **`StrataPack` vs the derived GGUF route**: does `ModelRef` need a `route` field, or is the format
   plus the adapter's own state enough? *v1: format only.*
6. **Folder-shaped models**: `ModelRef.files[0]` may be a directory (audio). Does the registry's model
   identity/fingerprint need a per-file list for a folder, or a declared digest?
7. **`Prepared` and the instance file**: the registry stores `launch.*` (today's full `LaunchOptions`).
   `Prepared.options` reuses that struct; should the contract narrow to the fields the command line
   reads, or keep the full value for the bridge?
8. **`health` timeout ownership**: the registry's `ready_timeout` is today's 1800 s setting; should the
   manifest carry a suggested value, or is it always the registry's policy?
9. **`health` transport (closed in round 2).** `health(spec)` makes exactly one probe of the assigned
   loopback endpoint and returns what it saw; the supervisor repeats the calls and owns the timeout,
   port ownership, warm-up and publishing. The contract keeps the network read; there is no
   declaration-only variant.
10. **`stop` request vocabulary**: HTTP and stdin are enough for the four + audio. A future engine that
   needs a signal or a control socket adds a variant; no process spawning.
11. **Access log and run folders**: one gateway-wide log with `alias` (§11 Q8) and per-instance run
    folders; retention is a registry policy.
12. **`EngineKey` everywhere?**: v1 maps at the boundary. Is a full replacement of `EngineId` wanted
    before 0.2.0? *v1: no.*
13. **The built-in manifest table's home**: code constants (v1) vs a signed data file. The second needs
    Q2.
14. **Does `Prepared` remain serializable?**: the instance file stores the launch params, not the
    prepared value. If the registry caches prepared plans on disk, fingerprints and artifact paths must
    have their own schema.
15. **`LaunchSpec.env` deny-list**: built-in adapters are trusted code in 0.2.0, so any key is allowed
    for them. Before a third-party manifest can set env in 0.2.x, should the registry refuse `PATH`,
    `LD_PRELOAD`, `LD_LIBRARY_PATH`, `DYLD_*` and similar loader/runtime variables? *v1: no deny-list;
    the trust rule already keeps third-party manifests out.*
16. **Compiled CUDA architectures of a provided build**: an `EngineBuild` carries the backend
    (`cuda12`/`cuda13`) but not the SM architectures the installed `ggml-cuda.dll` was compiled for.
    A manually provided CUDA build can therefore pass `capabilities`, `device_set` and `launch` on a
    card it has no kernels for; the first signal is the engine's own
    `CUDA error: no kernel image is available for execution on the device`. Today `capabilities` is a
    hardware answer, so it cannot say `No` for a proven build/card mismatch. A later version could
    record the compiled CUDA architectures at import (from `cuobjdump` or the build metadata) and
    answer `RunOn::No` only when the installed build is proven not to contain the card's SM; until
    then this stays an engine-side error, never a Plinth guess.

---

## 18. References

| Ref | What it establishes |
| --- | --- |
| `docs/instances-v1.md` (PR #183) §9 | guardrails: no estimate refusal, no eviction, no downgrade, no background conversion, structural blocks, verbatim errors |
| `docs/instances-v1.md` §10.1 | the exact minimal contract surface (this document) |
| `docs/instances-v1.md` §10.2 | telemetry/queue/restart/eviction/estimates are out |
| `docs/instances-v1.md` §10.3 | values, not globals; pass-through errors |
| `docs/instances-v1.md` §1.2, §2, §3, §4, §8 | instance file, lifecycle, ports, routing, isolation |
| `supervisor.rs:106` | single-instance `Current` |
| `supervisor.rs:257-491`, `:501-560`, `:617-782` | start/stop, cleanup, job and model locks |
| `supervisor.rs:124` | 1800 s readiness default |
| `supervisor.rs:387-427` | `/health` polling |
| `gateway/mod.rs:165-193` | one `ActiveBackend` |
| `gateway/mod.rs:688-701` | `/v1/messages` probe |
| `adapter.rs:29-67` | side inputs |
| `adapter.rs:71-251` | `EngineAdapter`, `gpu_plan`, `plan`, `prepare`, `launch_spec`, `warm_up` |
| `types.rs:15-20` | closed `EngineId` |
| `types.rs:73-170` | `Backend` |
| `types.rs:271-300` | `InstalledBuild`, `ModelFiles` |
| `types.rs:447-760` | `LaunchOptions`, `Tuning` |
| `types.rs:833-890` | `PrepPlan`, `InputIdentity` |
| `types.rs:927-984` | `Prepared.port`, `Endpoint`, `LaunchSpec` |
| `types.rs:1114-1230` | argument splitting/validation (`--port` and friends) |
| `caps/mod.rs:1-27`, `:46-165`, `:247-350`, `:579-605` | evidence, unknown policy, Mode, `ensure_recorded`/`record_startup` |
| `caps/probe.rs:178-180`, `:544-546` | probe caches (keyed by exe/pack) |
| `devices.rs:29-56`, `:142-225` | `BackendDevice`, `GpuBinding`, `known_devices_in` |
| `devices.rs:227-229` | device cache |
| `gpuplan.rs:1-24`, `:31-160` | requested/supported/effective, `Supported`, `GpuPlan` |
| `multigpu.rs:1-30`, `:586-588`, `:776-778` | help/split probes and caches |
| `hardware.rs:58-98,178-230` | `HardwareFacts`, `Devices`, `GpuSet` |
| `fit.rs:48`, `:134-170` | PolyStrata RAM floor, `fit::check` (display-only in the target) |
| `job.rs:200-460,526-670` | job object / process group |
| `library.rs:39-68` | run folders |
| `mtp.rs:822-825`, `:872-915` | upgrade jobs, model locks, start refusal |
| `metrics/mod.rs:182,288` | one pid source |
| `metrics/sys.rs:246-295` | `ProcMeter` |
| `control.rs:341-372` | Python control-server launch + run config |
| `llama_cpp/mod.rs:254`, `:465`, `:896-899` | port at prepare; extra args last |
| `strata/mod.rs:1354`, `:1436,1469` | port at prepare; native/GGUF args |
| `polystrata/mod.rs:787`, `:838-905` | port at prepare; device plan |
| `basalt/mod.rs:1290,1849`, `:2040-2090` | port at prepare; one-card config; endpoint |
| `engine_build.rs:35-120`, `build_manifest.rs:1-30` | build record and installed-file manifest |
| `crates/plinth-engines/src/contract/*` | the skeleton and the fake |
| `crates/plinth-engines/tests/contract_v1.rs` | the suite shape |

---

## Appendix A: a manifest, as JSON

```json
{
  "schema": 1,
  "contract": "plinth.engine/v1",
  "min_core_version": "0.2.0",
  "engine_id": "plinth_audio",
  "version": "0.1.0-audio",
  "backend": "cpu",
  "build_dir": "engines/plinth_audio/0.1.0-audio",
  "executable": "plinth-audio-host.exe",
  "health_path": "/health",
  "accepts_extra_args": true,
  "toolchain": "msvc",
  "arch": "x86_64"
}
```

No executable outside `build_dir`, no command line, no env var, no URL, **no trust field**. The trust
is set by the loader after it knows where the bytes came from. The launcher is Plinth's code; the
manifest is the build description.

## Appendix B: what "no behavior change" means in phase 1

`git diff origin/main -- crates/plinth-engines/src` in this branch:

* `lib.rs`: one added `pub mod contract;`.
* `contract/mod.rs`, `contract/fake.rs`, `bin/plinth_fake_engine.rs`: new files.
* `adapter.rs`: `SideInputs` gains `serde` derives.
* `types.rs`: `Endpoint` and `SpecFile` gain `Eq`.
* `Cargo.toml` files: `semver` gains the `serde` feature and `plinth-engines` gains the `semver`
  dependency (already in the lock; no new crate is downloaded).
* `.github/workflows/ci.yml` and `ci-linux.yml`: one step each for `--test contract_v1`.
* `tests/contract_v1.rs`, `docs/engine-contract-v1.md`: new.

No existing function, default or engine path is changed. `cargo test -p plinth-engines --lib` plus
`--test contract_v1` are the phase-1 gates; the heavy integration tests stay run-by-hand as
`CONTRIBUTING.md` says.
