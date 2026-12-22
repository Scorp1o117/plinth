# Plinth 0.1.9: two instances at once — implementation design

**Status:** design for review, not implemented. Documentation only; nothing in this branch changes code. Revised after
the design-gate review: routing (§4.1–§4.2), port ownership (§2.2, §3), the queue (§5), the migration mapping (§6),
the guardrails (§9, §9.1) and one gateway per library (§8).
**Scope of 0.1.9:** the gateway process runs up to **two engine instances at the same time**, routes `/v1` by the
request's `model` field, and keeps the existing single-model behaviour for the instance called `default`. Web and
managed UI are redesigned elsewhere, so 0.1.9 ships **CLI + API only**; the 0.1.7 single-model UI keeps working
because everything it calls still drives `default`.
**Reference point of every code fact below:** `main` at `0e0d557` (`Bench: ask PolyStrata through chat, and report an
installed llama.cpp (issue #179) (#180)`). File and line numbers were read from that tree.

---

## 0. What "single instance" means in the code today

The single-instance assumption is not one flag; it is five owners of one slot, and every one of them has to become
per-alias before two instances can run.

| What | Where | Today |
| --- | --- | --- |
| The resident engine process | `crates/plinth-engines/src/supervisor.rs:106` `type Current = Arc<Mutex<Option<Instance>>>` | At most one child; `start` refuses with `Error::AlreadyRunning` (`supervisor.rs`, `start`'s match on `InstanceState`) |
| The running model | `crates/plinth-engines/src/host.rs:77` `running: Arc<std::sync::Mutex<Option<RunInfo>>>` | One `RunInfo` (`host.rs:162`) with one `generation` (`host.rs:184`) |
| The start/stop lock | `crates/plinth-engines/src/host.rs:89` `op: tokio::sync::Mutex<()>` | One operation at a time **for the whole process**, held across the whole wait for ready |
| The gateway's forwarding target | `crates/plinth-engines/src/gateway/mod.rs:193` `backend: RwLock<Option<ActiveBackend>>` | One backend; `set_backend(None)` is called before any stop (`host.rs:667`, `host.rs:1040`) and clears the only route there is |
| The access log and the pid set | `crates/plinth-engines/src/host.rs:768` `set_access_log(run_dir/access.jsonl)`; `crates/plinth-engines/src/metrics/mod.rs:288` `set_pid_source` | One file, one pid source: a second engine would overwrite the first one's |

Two facts the design must not lose:

* **Ports are already per-launch, not per-process.** `crates/plinth-engines/src/supervisor.rs:33` `free_port()` binds
  `127.0.0.1:0`, reads the port and closes; each adapter picks one while preparing
  (`crates/plinth-engines/src/llama_cpp/mod.rs:254`, `strata/mod.rs:1354`, `polystrata/mod.rs:787`,
  `basalt/mod.rs:1290`), and `launch_spec` puts it into the endpoint (`llama_cpp/mod.rs:465`).
* **The gateway address is fixed and independent of the engine.** `crates/plinth-engines/src/gateway/mod.rs:63`
  `DEFAULT_ADDR = "127.0.0.1:17870"`, overridden only by the user's `gateway_port`
  (`crates/plinth-runtime/src/settings.rs:21` `DEFAULT_GATEWAY_PORT = 17870`, applied in
  `GatewayConfig::from_settings`, `gateway/mod.rs:131`). Clients never change address; only the forwarding target does
  (`gateway/mod.rs`, module doc line 7).

Everything in this document keeps those two facts.

---

## 1. The instance model

### 1.1 Where the file lives

```
<library>/instances/<alias>.json         one file per instance
<library>/instances/.lock                the write lock (empty, created on first use; one write at a time, §1.4)
<library>/instances/.gateway.lock        the gateway's library lock, held while this process is the gateway (§8)
<library>/instances/backup-<stamp>/      the 0.1.x files copied before the migration writes anything (§6)
```

Reasons for one file per instance instead of one `instances.json`:

* a corrupt file disables **one** alias, not the whole set (§1.5);
* a write touches one instance, so two starts at the same moment do not rewrite each other's record;
* the alias is the routing key, the `/i/<alias>/` path segment, the log-file name and the file name — one name in one
  place, and `ls` shows what exists.

This follows the repo's per-entity convention: `plinth.model.json` inside a model folder
(`crates/plinth-engines/src/modelmeta.rs:46-47`, `SCHEMA = 1`), `autoload.json` at the library root
(`crates/plinth-engines/src/autoload.rs:68-69`), `settings.json` in the data folder
(`crates/plinth-runtime/src/settings.rs:105-115`).

**Alias rules** (validated on read and on write):

* `^[a-z0-9][a-z0-9_-]{0,31}$`, compared case-insensitively (Windows file names);
* unique against every other instance alias **and** against every other instance's `model_alias` (§4.1), else
  `instance_alias_conflict` at create time, naming both files and the ID that is claimed twice;
* the migrated instance is always `default`.

`alias` and `model_alias` are not two kinds of name, they are **two IDs in one map** (§4.1): no ID may be claimed
twice, whichever field it comes from, and both are routable and listed by `/v1/models` (§4.2).

### 1.2 The file (schema 1)

```json
{
  "schema": 1,
  "alias": "default",
  "model_alias": "Qwen3-0.6B-Q8_0",
  "created_at": "2026-12-11T06:12:03.412Z",
  "updated_at": "2026-12-11T06:12:03.412Z",
  "engine": {
    "id": "llama_cpp",
    "version": "b12971",
    "backend": "cuda12",
    "commit": null,
    "build_dir": "engines/llama_cpp/b12971-cuda12"
  },
  "model": {
    "sha256": "9f2c0a5e6c1f4c0e8a3d5b7f9e1c2a4b6d8e0f1a2b3c4d5e6f708192a3b4c5d6",
    "library_id": "Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf",
    "name": "Qwen3-0.6B-Q8_0.gguf",
    "size_bytes": 639446688,
    "shards": 1
  },
  "launch": {
    "preset": "balanced",
    "profile": null,
    "context": 8192,
    "devices": "0,1",
    "gpu_layers": null,
    "n_cpu_moe": null,
    "cache_type": "q8_0",
    "flash_attn": null,
    "batch_size": null,
    "threads": null,
    "embedding": false,
    "extra_args": []
  },
  "port": 51423,
  "auto_load": "deny",
  "keep_warm": { "mode": "manual", "idle_unload_minutes": 0 },
  "restart": { "mode": "no", "max_attempts": 3, "backoff_secs": [5, 20, 60] },
  "queue": { "waiters": 4, "wait_secs": 30 },
  "last_run": {
    "run_dir": "runs/20261211-061203-llama_cpp-default",
    "pid": 4812,
    "started_at": "2026-12-11T06:12:05.002Z",
    "state": "running"
  },
  "last_exit": { "at": "2026-12-10T22:41:19.870Z", "state": "crashed", "exit_code": 1,
                 "line": "error: failed to allocate compute buffers" }
}
```

| Field | Type | Meaning and the code it maps onto |
| --- | --- | --- |
| `schema` | `1` | Format version, under the repo's key (`modelmeta.rs:46` `SCHEMA`, `autoload.rs:69` `CONFIG_SCHEMA`, `settings.rs` `SETTINGS_SCHEMA`), not `schema_version` (§11, question 2). A file whose version is **newer** than this build knows is not used (see §1.5). |
| `alias` | string | The instance's own name: routing key (§4), `/i/<alias>/` segment, file name, log tag. |
| `model_alias` | string | What clients may put in `model` for this instance (today: `Endpoint.alias`, `types.rs:944-949`, defaulted from the model name or `--alias`, `llama_cpp/mod.rs:433`). Distinct from `alias` so that `plinth run --alias X` keeps meaning what it means today, and the **second ID** this instance contributes to the routing map (§4.1) — so it must not duplicate any other instance's `alias` or `model_alias`. |
| `created_at`, `updated_at` | RFC 3339 UTC, ms | Same shape as `utc_iso` (`crates/plinth-engines/src/library.rs:109`). `updated_at` changes on every write. |
| `engine.id` | `llama_cpp`\|`strata`\|`polystrata`\|`basalt` | `types::EngineId` (`types.rs:15`). |
| `engine.version`, `engine.backend` | string\|null | `types::BuildRef` (`types.rs:246`): the folder name is `<version>-<backend>` (`BuildRef::dir_name`). `null` together with `engine.build_dir` (= no build selected yet, or `engine.follow_active`; see those rows). |
| `engine.commit` | string\|null | Source commit when known (`InstalledBuild::commit`, `types.rs:271`). |
| `engine.build_dir` | library-relative path\|null | `Library::engines_dir`/`build_dir` (`crates/plinth-engines/src/library.rs:24-33`). Library-relative so a moved library keeps working; an absolute path would not survive `plinth library move` (`plinth-runtime/src/library/migrate.rs`). `null` together with `engine.version` and `engine.backend` means **no build selected yet** (the recorded intent; §6.2 writes those nulls when no build is installed), unless `engine.follow_active` is `true` (then it means “the active build”). |
| `engine.follow_active` | bool, optional (default `false`) | Follow `<library>/engines/<engine>/active.json` at every start instead of pinning a build (issue #313). Written only with the all-null triple; a pinned record never carries it, so an engine update never changes what an existing instance runs. `plinth instance engine <alias> --follow-active` sets it and `--build <folder>` pins one again. The file is not rewritten when the active build moves. |
| `model.sha256` | 64 hex \| null | **The model's identity.** Content hash, never a path (§1.3). `null` only for a definition written without hashing (`instance migrate --no-hash`): the first start hashes the file, writes the hash into the record and enforces it from then on. |
| `model.library_id` | string | A `LibraryModel::id` (`crates/plinth-engines/src/manage.rs`, `owner/repo/rev/file.gguf`): the locator used to *find* a candidate and for people and logs. Never sent to a remote device with an absolute path. |
| `model.name`, `size_bytes`, `shards` | string, u64, u32 | Display and a cheap pre-check before hashing; `ModelFiles` (`types.rs`, `shards[0]` is what the engine is given). |
| `launch.*` | optional fields | The launch parameters, one-for-one with `types::LaunchOptions` (`types.rs:447`) and `modelmeta::LaunchProfile` (`modelmeta.rs:78-121`): `context`, `gpu_layers`, `n_cpu_moe`, `devices` (`auto`/`cpu`/`0,1`, `hardware::Devices`, `hardware.rs:73`), cache type, Flash Attention, batch, threads, `embedding`, `extra_args` (issue #74, one argv element each), and `preset`/`profile` naming where the values came from. |
| `port` | u16\|null | The port this instance ran on **last time**. Diagnostics and log reading only; it is never reserved (§3). |
| `auto_load` | `deny`\|`allow` | May a request that names this alias start the instance? Same two values as `modelmeta::AutoLoadPolicy` (`modelmeta.rs:56-61`). Default `deny`, as today. |
| `keep_warm.mode` | `manual`\|`keep_warm`\|`auto_unload` | `manual`: whatever a person or a request did stays until somebody stops it. `keep_warm`: started at gateway start and restarted after a crash. `auto_unload`: **additionally** may be stopped when idle for `idle_unload_minutes`; off by default and *not* an admission rule (§9). |
| `restart.*` | object | Crash policy (§2.4). `mode: "no"` is the default: 0.1.7 never restarts a crashed engine, and 0.1.9 keeps that unless a person asks. |
| `queue.*` | object | Gateway-side queue for this instance (§5): `waiters` (`0..=4`, default 4 — how many requests may wait behind the single execution slot) and `wait_secs` (`1..=600`, default 30, the longest a waiter may wait). |
| `last_run` | object\|null | The run folder of the last start (`<library>/runs/...`, §2.5), its pid and when the state was last written. |
| `last_exit` | object\|null | `state` (`stopped`\|`crashed`\|`failed`\|`orphaned`), `exit_code`, and `line`: the engine's own last error line, **verbatim**, kept for display when the run folder is gone. |

The record is a **definition plus diagnostics**, never a claim about the present. `running` is not a field: whether an
instance runs is asked from the process that hosts it (§4.6) — a file cannot know.

### 1.3 The model reference is a hash, not a path

Resolution order at start (no guessing, no silent re-pointing):

1. `Cas::open(<library>/store)` (`plinth-runtime/src/library.rs:222` `open_cas`, `plinth-core/src/cas/mod.rs:175`) —
   `has_blob(sha256, size_bytes)` and `blob_path(sha256)`. The store layout is
   `<library>/store/sha256/<first 2 hex>/<64 hex>` + `index.json` (`plinth-core/src/cas/mod.rs:1-12`).
2. Otherwise the file at `<library>/models/<library_id>`, checked against the digest record
   (`<library>/derived/.model-digests.json`, `crates/plinth-engines/src/model_digest.rs:1-25`): a matching record, or
   one hashing pass (`model_digest::ensure`) must yield exactly `sha256`. A model imported from another volume is
   referenced in place and has no store blob (ADR 0002, "Data root": an imported folder is hardlinked into the store on the same volume, else referenced in place, never moved), which is
   exactly why the hash is the identity and the id is only a locator.
3. If neither gives a file whose content is `sha256`: **structural block** `instance_model_mismatch` (§9), shown with
   the expected and the found digest. The instance is not started, nothing is rewritten, and the record is not
   "repaired" to the new file.

The one exception is a record with `model.sha256: null` (§6.2, `instance migrate --no-hash`): there is nothing to compare
yet, so the first start hashes the file it resolves and writes that hash into the record. After that write the rule above
applies with no exception, so a later replacement of the file is a mismatch, not a new model.

Legal today, by design: two instances may reference the **same** `sha256`, and one may use the same file on a different
device set / context / alias. Model occupancy locks are shared for a start
(`plinth-runtime/src/filelock.rs`, `LockKind::Start` → `try_lock_shared`, mirrored in
`crates/plinth-engines/src/mtp.rs:884` `start_locks`), so two readers are allowed; a maintenance job still cannot
replace a file two running instances read.

### 1.4 Writes stay atomic

* One writer at a time: `File::create(<library>/instances/.lock)` once, `try_lock()` (the same platform lock the rest of
  the crate uses — `plinth-runtime/src/filelock.rs:278`) held across read-modify-write. In 0.1.9 the running gateway is
  the only writer while it exists (§4.1, §8); the lock still matters for the writes made with nothing to ask — a
  `create|remove` on a library no gateway serves, and a person editing a file — because without it last-writer-wins
  would silently drop an instance.
* Write `<alias>.json.tmp` in the same directory, then replace the entry in one operation:
  `plinth_runtime::filelock::replace_file` is exactly this (`MoveFileExW` + `MOVEFILE_REPLACE_EXISTING` +
  `MOVEFILE_WRITE_THROUGH` on Windows, `rename` elsewhere) and is already the crate's "one operation" helper.
  `std::fs::rename` over an existing file is what `settings.rs` uses (`write_settings`, `settings.rs:~95-103`) and what
  `autoload.rs::save` uses; either is acceptable, `replace_file` is preferable because it documents the Windows flags.
* A failed write removes the `.tmp` and reports; the old file stays.
* A rename to another alias (a future `instance rename`) is write-new-then-delete-old under the same lock, in that
  order, so an interrupted rename never loses both records.
* **The write lock is not the gateway exclusion.** It is held for one read-modify-write and never across a start. "This
  process is the gateway for this library" is a different lock, held for the process' lifetime (§8, "One gateway per
  library"). One lock, one purpose, so a long record write can never be mistaken for a live gateway and a live gateway
  can never block a `create`.

### 1.5 A corrupt file never takes anything else down

On read:

| Condition | What Plinth does |
| --- | --- |
| not JSON, wrong types, alias not matching the file name, out-of-range values | **The file is kept untouched.** The alias is listed as unusable with the parse error (`"error": "..."` in `plinth instance list --json`), `start`/`restart` on it answer `instance_unreadable` before anything starts, every other alias and the gateway work normally. |
| `schema` newer than this build | Same, with a sentence naming both versions: the file is not downgraded and not rewritten. |
| `schema` missing | Read as 1 (the only version that exists). |
| an ID (`alias` or `model_alias`) another instance also claims | Both records stay readable and both instances keep running; the duplicated ID is dropped from the routing map and refused on use (§4.1). Nothing is rewritten and neither record is disabled. |
| file missing | The alias simply does not exist (`instance_unknown`). |

Precedent for the shape: `LibraryModel::settings_error` (`crates/plinth-engines/src/manage.rs`) reports a model whose
saved settings cannot be read, for that model only, and the listing still works.

Plinth **never** deletes or rewrites a file it could not parse. The only recovery is a person fixing or removing it,
and the message says which file and what was wrong.

---

## 2. Lifecycle

### 2.1 States

The public state of an instance is one of five values. Internally the supervisor keeps its own richer enum
(`crates/plinth-engines/src/supervisor.rs:50-58`), which maps onto them:

| Instance state | From the supervisor | Meaning |
| --- | --- | --- |
| `stopped` | no `Instance` in `current` | Nothing of this instance runs; the model's file locks are released (`CleanupPhase::Done`). |
| `starting` | `InstanceState::Starting` | The process exists, the job is assigned, and the publish gate of §2.2 has not passed yet: the health probe, the ownership proof or the warmup is still outstanding. |
| `running` | `InstanceState::Ready` | The publish gate passed (health, ownership, warmup — §2.2); the gateway forwards to it. |
| `stopping` | `InstanceState::Stopping` | A stop was asked for; the job is being taken down. |
| `failed` | `InstanceState::Crashed { exit_code, log_tail }` and `InstanceState::CleanupStuck { active, since }` | The process ended without being asked to, **or** ended and left processes behind. |

`CleanupStuck` stays visible as `failed` plus a `cleanup` sub-object in every API answer (`{"cleanup": {"stuck": true,
"active": 2, "since": "..."}}`), because it changes what the user can do next: the model's files stay locked and a start
is refused until the job is empty (`supervisor.rs`, `start`'s `CleanupStuck` arm). Dropping it would hide the one state
where "retry" cannot work.

### 2.2 Legal transitions

```
stopped ──start──▶ starting ──health 200──▶ running
                      │                        │
                      ├─crash──▶ failed ◀──crash┘
                      │            │
                      └─stop──▶ stopping ──job empty──▶ stopped
failed ──start (only when the previous process tree is empty)──▶ starting
failed(cleanup stuck) ──job empty──▶ failed (still, until a start or a stop)
running ──stop──▶ stopping ──▶ stopped
any ──Plinth exits──▶ stopped (the job object takes the processes down)
```

Rules:

* `starting → running` only when **four** things hold, and this is stricter than 0.1.7: the health endpoint answered,
  the process is still alive, the listening socket on the assigned port is **proven** to belong to this launch
  (§3, "Proof of ownership, then publish"; the association the proof rests on is "The socket's identity is not its
  owner"), and the warmup the engine asked for — if it asked for one — has been completed. The existing publish check
  (`Supervisor::publish_if_alive`, `supervisor.rs:225-236`) plus `job::process_alive`
  (`crates/plinth-engines/src/job.rs:749`) covers the first two; ownership is new and runs inside the same publish
  gate, so not one request is forwarded before the proof. A crash recorded a moment earlier is never overwritten by a
  late 200.
* **`Readiness::Ready` is the engine's answer, not the whole gate.** It means "the engine says it is ready"; it does
  **not** promise that warmup passed. The **Supervisor** owns the rest: it verifies port ownership (§3), sends the
  warmup when the engine asks for one (§10.1 #3), and only then publishes the route. A `/health` that answers while
  the warmup is refused is a start that never publishes a route: the instance does not become `running`, and the
  refusal reaches a person in the engine's own words (§3, "Warmup comes after the proof and before the route").
* **A 200 on the port is not proof of readiness.** With the child alive and something else answering on that port, the
  answer is indistinguishable from the engine's own — the port may have been taken between `free_port()` and the
  engine's `bind` (§3). Only the kernel's answer about the socket's owner distinguishes them.
* If ownership cannot be proven, the supervisor retries the allocation **once**; if the second proof also fails, the
  instance is `failed` with `instance_port_unowned` (§3) and **no route is published**. That failure is per instance:
  the other instance keeps its route, its port and its queue.
* `failed → starting` is refused while the previous launch's processes still exist, or while the final cleanup tail
  after the job handle is gone has not finished releasing that launch's resources. The job/process-group count is the
  decisive fact, with the existing sentence "…crashed and its processes are still being cleaned up… Nothing was started."
  That refusal is per instance; it never blocks the other instance's start. A crash restart's backoff is not process
  cleanup: a person's confirmed start may supersede that pending relaunch once the crashed tree is empty.
* `stopping` is terminal for a request: no new request is admitted to that alias, and the waiters already in its queue
  are answered at once with 503 `instance_stopping` (§5.2) instead of waiting out their timeout.
* There is no `paused`, no `draining`, no `restarting`: a restart is `stop` then `start` and is reported as such.

### 2.3 Who drives it

* **The gateway process owns running instances.** That is the CLI (`plinth run`, `plinth serve`, `plinth gateway`) or the
  desktop app: whatever holds `EngineHost` (`crates/plinth-engines/src/host.rs:68`). Instances live in its memory; the
  files are definitions and the last exit status.
* **The CLI's `instance start|stop|restart` asks that process**, through the management API on this PC
  (`crates/plinth-cli/src/instance.rs`, `send_signed` with the local management token; routes under `/plinth/v1/...`,
  `RouteClass::Management`, `gateway/security.rs:128`). The CLI never spawns an engine of its own: two processes each
  believing they own an instance would break §1.4 and the one-gateway-per-library rule (§8).
* **A person, or the desktop UI,** is the same caller as the CLI. The 0.1.7 UI keeps its entry points
  (`/plinth/v1/models/load`, `/plinth/v1/stop`) and they now drive `default` (§6.4).
* **Plinth exiting** stops every instance: `EngineHost::shutdown` (`host.rs:1045`) stops the (today: single) instance,
  then the gateway, then metrics. 0.1.9 stops all instances in parallel, each with its own wait for
  `CleanupPhase::Done`.

### 2.4 Crash policy

Today a crash is *recorded* and nothing restarts it: the exit watcher sets `InstanceState::Crashed`, emits
`EngineEvent::Crashed` and waits for the job to empty (`supervisor.rs`, `watch`). 0.1.9 adds an opt-in policy, per
instance:

| `restart.mode` | Behaviour |
| --- | --- |
| `no` (**default**) | A crash stays a crash. The alias answers 503 `instance_failed` with the engine's own last line; the person decides. |
| `on_failure` | Up to `max_attempts` (default 3) starts after a **crash**, with `backoff_secs` (default 5, 20, 60; the last value repeats). |

Non-negotiable points of that policy:

* **A restart waits for the previous cleanup.** The crash watcher relaunches only after the crashed launch's
  job/process group is empty. The relaunch's spawn is serialized with a person's start for the same alias: if the
  person's start wins, the pending relaunch is superseded; if the relaunch wins, the later start joins that starting
  generation and returns it once it publishes. The relaunch publish gate does not hold the operation lock, so a
  deliberate stop can still interrupt it promptly.
* **A deliberate stop is not a failure.** `EngineEvent::Stopped` (and `Ended::Stopped`) never restart.
* **Giving up shows the engine's words.** After the last attempt the instance is `failed` with
  `instance_restart_exhausted`, and `last_exit.line` + `last_run.run_dir` are what the CLI prints: the engine's own line, not
  Plinth's reading of it (§9).
* **A restart is one instance's business.** It never stops, replaces or delays another instance; it never changes the
  launch parameters (no smaller context, no fewer GPU layers — that would be a downgrade, §9), and it never runs
  `retry_launch` (§9, invariant 3): changed parameters need a confirmation from the person, and nobody is present at a
  crash restart.
* The restart counter resets when the instance reaches `running` **and** stays there for `restart.reset_after_secs`
  (default 300). Otherwise a crash loop that recovers for a second at a time would restart forever.

### 2.5 Logs

Per start, unchanged from today: `<library>/runs/<yyyymmdd-hhmmss>-<engine>/`
(`crates/plinth-engines/src/library.rs:49` `new_run_dir`) holding `launch.json`, `launch.bat`, `stdout.log`,
`stderr.log` and the gateway's `access.jsonl` while that run was the only one. `log_tail` already reads the last *n*
lines of `stderr.log` then `stdout.log` from the end (`supervisor.rs`, `log_tail`/`tail_lines`), which is what the crash
message and `plinth instance logs` use.

Two changes for 0.1.9:

1. the run folder name gets the alias: `<stamp>-<engine>-<alias>` (`new_run_dir` gains an argument), because two runs of
   the same engine are now normal and a folder listing must say which is which;
2. the gateway's access log moves out of the run folder to `<library>/logs/gateway-access.jsonl` (one per gateway, one
   line per request with its alias, the format of `gateway/mod.rs`'s module doc), because `host.rs:768` today points it
   at the *current* run folder and a second instance would send it somewhere else mid-flight.

`plinth instance logs <alias>` reads `last_run.run_dir` from the record: `stderr.log` then `stdout.log`, last *n* lines
(default 80), plus a `run_dir` field so a person can open the whole file. No new log files are kept in parallel: one
copy of the engine's output, where the engine wrote it.

### 2.6 Orphans when Plinth exits or crashes

* **Windows:** every engine child is in a Job Object created with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`
  (`crates/plinth-engines/src/job.rs:236`); the handle dies with Plinth, the kernel kills the whole job — including
  helpers the engine started. The child is created suspended (`CREATE_SUSPENDED`, `supervisor.rs` `start`) and put into
  the job *before* its first instruction, so nothing it starts can escape.
* **Unix:** the engine runs in its own process group (`cmd.process_group(0)`, `supervisor.rs` `start`) and the supervisor
  registers the leader (`job.set_leader(pid)`); `terminate` kills the group. This is *not* a death watch: if Plinth is
  `SIGKILL`ed, the group can survive.
* **Every start also reconciles:** an instance record whose `last_run.state` says `running`/`starting` while nothing in
  this process owns it is written as `failed` with `last_exit.state = "orphaned"` and the sentence "the previous Plinth
  session ended while this instance was running". On Windows this is always true; on Linux it names the pid and port and
  says plainly that Plinth did not kill it and will not adopt it.
* **Do not trust a recorded pid alone.** `job::process_alive(pid)` (`job.rs:749`) answers "a process with this number
  exists", not "it is our engine": pids are reused. A safe kill needs the process' own start time beside the pid
  (`GetProcessTimes` is already used in `crates/plinth-engines/src/metrics/sys.rs:170-190`, but there is no shared
  helper). Until the Engine Contract can answer "this pid is my launch of this instance" (§10), reconciliation reports
  and never kills.

---

## 3. Ports and addressing

| Address | Rule |
| --- | --- |
| Gateway | **Fixed.** `127.0.0.1:17870`, or the user's `gateway_port` (`settings.rs:21`, `gateway/mod.rs:63/131`). Never derived from, or shifted by, an instance. Two instances do not move the client's address. |
| Instances | One free loopback port each, chosen at start, `127.0.0.1` only. |

**Allocation is a reservation, not a guess.** `supervisor::free_port()` (`supervisor.rs:33`) binds `127.0.0.1:0`, reads
the kernel's port and closes; its own doc comment says the port "is only reserved until the caller binds it". 0.1.9
keeps the call and puts two rules around it.

*Only one concurrent start may be given a candidate.* A process-wide `PortRegistry` (new,
`crates/plinth-engines/src/port.rs`) holds the candidate ports in a `HashMap<u16, Reservation>` behind one
`tokio::sync::Mutex`, and every allocation happens while holding it: two starts that race — two instances, or a retry
racing a first attempt — cannot be handed the same candidate, because a candidate the registry holds is never handed
out again. A reservation is released when the start fails, when the instance stops, and when the route is published; it
is not persisted, because a port belongs to one launch and `port` in the record is diagnostics (§1.2). **A launch that
cannot be constructed is such a failure:** `launch(prepared, preset, hw, port) -> ContractResult<LaunchSpec>` (§10.1
#2) returning an error means **no child process is started** at all, so the supervisor releases the reservation in the
same step and the engine's error text is preserved verbatim — it is not re-worded, and it is not turned into a Plinth
sentence (§9, invariant 6).

*Proof of ownership, then publish.* The kernel never hands out a port that is bound at the moment of the call, so the
only hole is the window between `free_port()` and the engine's own `bind` — and that window is exactly why a 200 proves
nothing: a stranger answering 200 with our child still alive is indistinguishable from readiness. After the health check
passes, the supervisor asks the operating system **who is listening on the assigned port** and compares that with this
launch:

| Platform | How the owner is read | Compared against |
| --- | --- | --- |
| Windows | `GetExtendedTcpTable(TCP_TABLE_OWNER_PID_ALL)` (`iphlpapi`; `windows_sys` is already a dependency): the `MIB_TCPROW_OWNER_PID` row whose `dwLocalAddr` is `127.0.0.1` and whose `dwLocalPort` is the assigned port, in `MIB_TCP_STATE_LISTEN` → `dwOwningPid` | the child's pid, or any pid in the child's Job Object (`JobObject::pids`, `job.rs:398`) |
| Linux | the `LISTEN` entry for the port in `/proc/net/tcp` + `/proc/net/tcp6` → socket inode, or the same socket's inode from an `INET_DIAG` (`sock_diag`) dump, which saves the `/proc/net` scan and **nothing else**; the pid holding that inode is then found by reading `/proc/<pid>/fd` links for `socket:[<inode>]` (this launch's pids first, then the table) | the child's pid, its process group (`set_leader`, `job.rs:693`), or any pid in that group |
| anything else | ownership cannot be read | the start fails with a sentence naming the platform; nothing is published |

**The socket's identity is not its owner.** A `sock_diag` dump answers a different question than the table asks: it
returns the listening socket's identity — its `SO_COOKIE`, its inode and the **UID** that created it — and **not the
pid holding it**. `INET_DIAG` is therefore a faster way to enumerate the socket and no substitute for the ownership
step, and the uid is no proof either: every engine Plinth starts runs under the same user as the gateway. Ownership is
established by exactly one association, and no cookie provides it:

* **Linux** — take the listening socket's inode (from `/proc/net/tcp*` or from the `sock_diag` dump) and look for
  `socket:[<inode>]` among the `/proc/<pid>/fd` entries of the pids recorded at spawn: the child's own pid, or a pid in
  its process group whose cgroup is the one the launch created. A match in a pid outside that set proves nothing.
* **Windows** — `GetExtendedTcpTable` returns `dwOwningPid` in the row itself, so the row *is* the association; the
  comparison against the job's pids is still the proof, and no handle, cookie or ETW substitute exists.

The comparison is against the **job / process group recorded at spawn**, never against "a pid that looks alive", for
the reason §2.6 gives: pids are reused, and "some process owns the port" is not "this launch owns it".

**An association that cannot be made leaves the port unowned.** Unreadable `/proc` (a hardened kernel, `hidepid`, a
container), no pid in the group holding the inode, an inode no fd links to, a `sock_diag` answer the kernel will not
give this process: each of these is the **unverified** case, not a softer "probably ours", and it takes the path below
without an exception — one re-allocation at most, then `failed` with `instance_port_unowned` and **no route
published**. Nothing in 0.1.9 treats a cookie, an inode, a uid or a passing 200 as ownership: a cookie without the
inode→pid association is an identity, and identity is not ownership.

*When ownership cannot be proven: retry once, then fail.* The supervisor releases the reservation, allocates one new
port and repeats spawn → ready → proof exactly once (`PORT_PROOF_RETRY = 1`). If the second proof fails as well the
instance is `failed` with `instance_port_unowned` (`detail` carries the port, the pid that owns it and the pids this
launch claims), the child is terminated and its job emptied like any other stop, and **no route is published**. What
this refuses is the tempting alternative: forward to whatever answered, or leave the mapping in place and hope.

*The engine's own words survive.* A bind failure the engine reports itself is still
`Error::StartFailed { reason, log_tail, run_dir }`; the proof adds a verdict only in the one case the engine cannot
report, because it may not know it lost the race.

**Warmup comes after the proof and before the route.** `health` answers only the probe's question (§10.1 #3), and an
engine may answer `/health` while refusing the warmup request it asks for before it can serve inference. The supervisor
sends that warmup itself, inside the same publish gate and only once ownership is proven, so the order is spawn → the
probe's answer → ownership proof → warmup → publish. A warmup the engine refuses ends the start: no route is published,
the child is taken down like any other stop, the reservation goes back to the registry, and the refusal is kept in the
engine's own words. `Ready` is never re-read as a warmup pass — it is the engine saying "I am up", not "the warmup
succeeded".

**Release.** Nothing holds the port, so "release" is just "nothing points at it any more". The gateway drops the alias →
port mapping the moment the instance stops or fails (`BackendHandle::clear_if_port`'s job today,
`gateway/mod.rs:179-190`), the reservation goes back to the registry, and a later request to that alias is answered from
the state, not from a stale port. `port` in the file is written for diagnostics only and is never used to reach an
instance.

**Conflict.** Three cases, three answers:

1. *Something else took the port between allocation and the bind.* The engine fails to bind and exits, or it binds
   nothing and never answers health: the start fails with the engine's own lines and no route exists. The retry rule
   above then applies once.
2. *Something else is listening on the assigned port.* Readiness may pass on the stranger's 200; the ownership proof
   fails; that is a failure of **this** start. The heuristic an earlier draft of this section proposed
   (`port_attempts` = 3, matching "address in use" inside the engine's own text within `bind_retry_window` = 10 s) is
   **dropped**: it reads English out of a log to decide whether to retry, and it cannot tell "our engine bound late"
   from "a stranger is on the port". One retry keyed on a fact the kernel gives us replaces it.
3. *Something else holds the gateway's port.* Unchanged: `bind_checked` refuses with "cannot listen on …: … (is another
   program using this port?)" (`gateway/mod.rs:332` `bind_checked`), and `plinth status`/`stop` already refuse to talk to a program
   that cannot prove it is Plinth (`crates/plinth-cli/src/instance.rs`, `peer_error`/`PeerError::Unverified`). A second
   Plinth does not take over an instance list either — and even on a **different** port it does not become a gateway
   for the same library, which is the library lock of §8, not a port check.

**Tests this needs** (new, `crates/plinth-engines/tests/port_ownership.rs` and `publish_gate.rs` plus the fake adapter
§10 asks for; none of them needs a real engine):

| Test | What it proves |
| --- | --- |
| `port_stolen_before_bind` | after allocation and before the child binds, a second listener takes the candidate port; the child exits, the instance is `failed`/`instance_port_unowned` after one retry, and neither `/v1` nor `/i/<alias>/…` ever forwards to the stranger |
| `stranger_answers_200` | a listener that is not this launch answers 200 on the port while the child is alive: the proof fails, no route is published, the instance is not `running` |
| `owner_mismatch_then_retry_succeeds` | the first proof fails and the second succeeds → `running` on the **second** port, both attempts visible as notes |
| `retry_exhausted_is_isolated` | both proofs fail for `coder` while `default` runs: `coder` is `failed`, `default` keeps answering, the gateway keeps its listener and `default`'s port is untouched |
| `concurrent_starts_get_distinct_ports` | two starts that race the registry never receive the same candidate port |
| `reservation_released_on_failure` | a failed start's port is available again, and a stop releases its reservation |
| `health_ok_warmup_refused_never_publishes` | the probe answers `/health` but the engine refuses the warmup: no route is ever published (nothing reaches `/v1` or `/i/<alias>/…`), the instance never becomes `running`, the child is taken down, the reservation is released, and the failure carries the engine's own refusal text unchanged |

**The per-alias direct route.** For clients that cannot or will not set `model`:

```
POST /i/<alias>/v1/chat/completions     same body, same stream, the instance is fixed by the path
POST /i/<alias>/v1/completions
POST /i/<alias>/v1/embeddings
POST /i/<alias>/v1/messages
GET  /i/<alias>/v1/models
GET  /i/<alias>/health                  { alias, state, port, model_alias }
```

* the alias segment is matched exactly like the routing key (§4.1); unknown → 404 `instance_unknown`;
* known but `stopped` → 503 `instance_not_running`, `stopping` → 503 `instance_stopping`, `failed` → 503
  `instance_failed` (with `last_exit.line`); a request that reaches a `running` instance whose queue is full is refused
  with 429 `instance_busy` (§5.1), not by a second error shape;
* everything after `/i/<alias>` is handled by the **same** function as `/v1`, with the "which instance" step
  pre-answered, so there is no second proxy, no second streaming path, and no second set of error shapes;
* it stays an **Inference** route for the security model: `security::classify` (`gateway/security.rs:128-134`) classifies
  by `/plinth/v1/` prefix, and `/i/...` is not management. No new key, no new exemption; an instance's direct route is
  exactly as reachable as `/v1` already is on that listener;
* the access log line carries the alias, so a person can see who used which one.

---

## 4. Gateway routing

### 4.1 `model` → alias

The routing step happens after the body is read, where the code already reads `model` today
(`gateway/mod.rs:1347`, `g.entry.model = v.get("model")…`).

**One ID map, built from the definitions.** Each instance contributes exactly two IDs: its `alias` and its
`model_alias`. The map is built from the records when the gateway starts and rebuilt by the gateway whenever a record
is created, removed or validly changed ("One writer" below) — there is no second copy to go stale — keyed on the
trimmed ID, case-insensitively, with each key pointing at exactly one alias. Three rules make it unambiguous:

* no ID may appear twice, across aliases and `model_alias`es alike; the write-time check is `instance_alias_conflict`
  (§1.1);
* every ID `/v1/models` returns routes to the instance that declares it, and nothing else is listed as an ID (§4.2);
* an engine's **self-reported** model id is never promoted to an ID. It is reported as `engine_model`, display only
  (§4.2), and routing ignores it, so an engine that answers `/v1/models` with `{"id":"model"}` or with the model file
  name cannot shadow an instance or invent one. Today's fallback to the running backend's alias
  (`gateway/mod.rs:1420`) is exactly the promotion this forbids.

**One writer, one map, and when a change becomes visible.** The map is not rebuilt by whoever happens to write a file:
while a gateway runs, **the gateway is the only writer**, because it is the process that holds the library lock (§8)
and therefore the only one that can write the record and swap the map in the same act.

* **The command goes to the gateway.** `plinth instance create|remove` (and the desktop UI's equivalents) send the
  command to the running gateway's management API (`/plinth/v1/instances…`, §2.3) and return **only after the gateway
  acknowledges that the routing map has been rebuilt** — not when the file was written. A second process writing a
  record behind a live gateway's back is the two-owner situation §8 exists to forbid.
* **With no gateway running, the CLI writes directly**, under the write lock of §1.4, and the next gateway start loads
  that file before its first request. That is the only writer besides the gateway, and it exists only while there is no
  gateway to ask.
* **External edits are tolerated, not trusted.** A file written by hand (or by an older tool, or by a copy of the
  library) is picked up by comparing **mtime + size + content hash** against the copy the map was built from, before it
  could be used. A file caught mid-write, or one that does not parse, **keeps the previous map serving** and is reported
  (§1.5): a half-written record is never turned into a map. A valid change rebuilds the map from all records and swaps
  the whole object in **one step**, so no reader ever sees half of an edit.
* **Visibility rule.** An **acknowledged** `create`/`remove` is visible to the **very next request** — read-your-writes:
  a client that just created `coder` cannot be answered `model_not_found` for it, and a client that just removed it
  cannot have one more request routed to it. An **external** edit is visible **before the next request that could use
  it**: the guard runs at the start of every request that reads the map — one `stat` of `instances/` plus one `stat`
  per record (one file per instance, so a handful of syscalls; no file is read unless a `stat` differs) — and the
  content hash is computed only for a record whose `stat` changed. If the guard catches a valid change, that request is
  answered from the rebuilt map, not the stale one.
* **One map object.** `/v1/models` (§4.2) and rule 2 below read the **same** `Arc<RoutingMap>` snapshot, with one
  version number, taken once per request. There is never a moment where the listing advertises an ID that routing
  refuses, or routing serves an ID the listing omits.

**A duplicate is refused, not resolved.** A duplicated ID can still reach the map from a hand-edited file or from a
second machine's records. The map does not pick a winner — a deterministic pick is a silent pick: the ID is dropped from
the map, `/v1/models` does not list it, `plinth instance list --json` shows both records with an `error` naming the
other file, and a request naming that ID gets `409 instance_alias_conflict` whose `detail` names both aliases and
neither answer is served. Every other ID of those two instances keeps routing; nothing is rewritten and neither record
is disabled (§1.5, applied to a conflict instead of a parse failure).

**Precedence.** The table is ordered, and the order is the decision:

| # | Condition on the request | Instance |
| --- | --- | --- |
| 1 | path form `/i/<alias>/...` | `<alias>` — the path wins, `model` is ignored; an unknown path alias is 404 `instance_unknown` |
| 2 | `model` matches an ID in the map (case-insensitive, trimmed) | the instance that declares it (the `model_alias` half is today's behaviour: `model` matches `ActiveBackend.alias`, `autoload.rs::matches`, `autoload.rs:204`); a duplicated ID is refused (§ above) |
| 3 | `model` missing, empty or whitespace | `default`; and if there is no `default` but exactly one instance exists, that one |
| 4 | `model` explicit and unknown, **exactly one instance exists** (compatibility mode) | that instance, recorded in the access log as a compatibility route |
| 5 | `model` explicit and unknown, **two or more instances** | `404 model_not_found`, listing every known ID |
| 6 | `model` empty, two or more instances and none of them `default` | `404 model_not_found`, listing every known ID |
| 7 | no instance at all (fresh install, nothing migrated) | the existing 503 `no_model_running` with its existing sentence (`gateway/mod.rs:1394-1396`) |

Rules:

* **An empty `model` may fall back; an explicit `model` may not.** Empty means "whatever you have", so `default` is the
  answer. A name means "this one": falling back would serve a different model under the name the client asked for, and
  the honest answer is the 404 with the IDs that do exist. `model_not_found` is already the code and the status for an
  unknown model in a request (`msg.rs:195`, used by the autoload and CLI paths today); it gains one parameter, `known`,
  so both catalogs can print the list (§4.6).
* **Compatibility mode is exactly one instance, and that is the whole of it.** Row 4 exists for a 0.1.7 client that
  sends a fixed name nobody renamed — an install that has not added a second instance has one possible meaning for any
  unknown name, so answering it keeps that client working, and the access log says so (`route: "compat"`). `plinth
  instance create` of a second instance ends the mode, deliberately: with two models in play the same name has two
  possible meanings, and guessing is exactly what §4.1 forbids.
* **The old name is the migration's job, not the router's.** Two things keep existing clients routing, and row 4 is only
  the second of them: (i) the migration records the name 0.1.7 handed clients as `model_alias` on `default` (§6.2), so
  rule 2 — not the compatibility rule — is what actually matches them, and (ii) the one-instance compatibility of row 4
  covers a client that sends a name the migration did not record at all (a hand-written `"model": "gpt-4o"`).
* Ambiguity is otherwise impossible by construction: `instance_alias_conflict` is refused at create time (§1.1).
* Matching is exact and case-insensitive on the trimmed name. No prefix, no glob, no fuzzy match: a typo must not pick
  the wrong model, and it is now a 404 with the list instead of a silent `default`.
* With instances, the **auto-load/switch machinery becomes per instance** (§5.3) and can never stop one instance to
  serve another (§9, "no automatic eviction").

### 4.2 `/v1/models`

Lists **every ID in the routing map** — each instance's `alias` and its `model_alias`, and nothing else — each with
`loaded`:

```json
{"object":"list","data":[
  {"id":"default","object":"model","owned_by":"plinth","loaded":true,"model_alias":"Qwen3-0.6B-Q8_0","instance":"default","engine_model":"Qwen3-0.6B-Q8_0"},
  {"id":"Qwen3-0.6B-Q8_0","object":"model","owned_by":"plinth","loaded":true,"instance":"default"},
  {"id":"coder","object":"model","owned_by":"plinth","loaded":false,"instance":"coder","model_alias":"coder-1.7B","auto_load":true}
]}
```

* Both names of every instance are listed (alias and `model_alias`), so a client that copies an id from the list and
  sends it back is routed where the list said — the list is generated from the same map rule 2 of §4.1 uses, not
  assembled per engine, so the two cannot disagree.
* `engine_model` is what the running engine answers about itself, **display only**: never an `id`, never routable, never
  added to the map even when it looks like a name a client would use. Today's `models_listing` (`gateway/mod.rs:1420`)
  asks the engine and falls back to the backend's alias; 0.1.9 asks each running instance and merges the answers into
  this field only.
* The engine's own `architecture` object is passed on beside it, unchanged, when the engine answered one: that is where
  the engine states its `input_modalities`, and a client that has to know what a run can really read (issue #282) reads
  it there. It is an annotation like `engine_model` — display only, never an `id`, never routable — and an engine that
  answers no `architecture` adds no field at all, so "not stated" stays "not stated" instead of becoming a claim.
* **Liveness is an annotation, never a source of IDs.** `loaded`, `engine_model` and the other liveness fields are
  obtained by **probing** each running instance, and a probe can fail, time out, or answer something unexpected. Each
  of those outcomes yields `unknown` (or omits the annotation) for that field and nothing more: it can never **add,
  drop or rename an ID**. The listing's IDs come from the routing map and from nowhere else (§4.1), so an instance that
  is slow, `starting`, `failed` or unreachable makes its own entry less informative — `"loaded": "unknown"`, no
  `engine_model` — never absent, never renamed, and never joined by an ID a probe invented.
* A duplicated ID is not listed at all (§4.1), rather than listed twice or resolved to a winner.
* The extra `auto_load` entries of `autoload::api_models` (library models a request may start) are **not** listed in
  0.1.9 unless an instance declares them: with an explicit unknown `model` answered by 404 (rule 5), advertising a
  library model that has no instance would advertise an ID that cannot be routed. What may be started is an instance
  with `auto_load: allow`, and that is exactly the `loaded: false, auto_load: true` entry above.
* With no instance at all: `{"object":"list","data":[]}` — today's answer (`gateway/mod.rs:1305-1307`).

### 4.3 Streaming pass-through

Unchanged and per instance: `proxy()` (`gateway/mod.rs:1447`) builds `http://127.0.0.1:<instance port><path>`, copies
`content-type`, streams `bytes_stream()` through `stream_response` (SSE chunk by chunk, nothing buffered), and keeps the
per-request metrics tap. The gateway keeps **one** `reqwest::Client` (`GwState.http`, connect timeout 5 s,
`gateway/mod.rs:366`) shared by both routes — an HTTP client is stateless and cheap; the per-instance isolation is
the target port, not the client.

`/v1/messages` keeps its two modes per instance: pass through when the engine answers it (`native_messages` probed at
publish time, `probe_native_messages`, `gateway/mod.rs:688`), translate otherwise (`translated_messages`,
`gateway/mod.rs:1506`). The probe result is a field of the instance's backend, so two instances may differ.

### 4.4 While an instance is `starting`

* A request that routes to a **starting** alias waits in that alias' queue (§5) and is forwarded as soon as the
  instance is `running`. It is never answered by the *other* instance — a request naming `coder` must never be served by
  `default`, however long the wait.
* If a start was triggered *by this request* (auto-load, §5.3), the request is the one that joins the single flight, as
  today: `AutoLoadConfig::timeout_secs` (default 120, `autoload.rs:104`) bounds the wait; at the timeout the answer is
  504 `load_timeout` and **the load goes on in the background** (`autoload.rs:45-46` module doc; the `None` arm at `autoload.rs:331-337`) — the
  next request finds it ready.
* If the wait is the queue's (not the load's, §5.2), the answer is `503 instance_starting` with `Retry-After: 5` —
  and a request that finds the queue already full is refused at once with `429 instance_busy`, never with a third kind
  of waiting (§5.1).
* Requests for **other** aliases are not delayed by a start in any way: no shared lock, no shared queue.

### 4.5 Health and status

`GET /health` and `GET /plinth/status` (`gateway/mod.rs:1278-1296`) gain `instances` and keep `backend`:

```json
{"gateway":"ok","uptime_secs":812,"backend":{...the default instance, unchanged...},
 "instances":[{"alias":"default","state":"running","port":51423,"model_alias":"Qwen3-0.6B-Q8_0","engine":"llama_cpp",
               "queue":{"in_flight":1,"queued":2,"refused_total":0,"cancelled_total":0}},
              {"alias":"coder","state":"starting","port":51424,"model_alias":"coder","engine":"llama_cpp",
               "queue":{"in_flight":0,"queued":4,"refused_total":3,"cancelled_total":0}}],
 "messages_mode":"auto","thinking":{...},"remote":{...}}
```

`backend` keeps its exact 0.1.7 shape (`ActiveBackend`: `port`, `alias`, `native_messages`, `engine`) and keeps meaning
"the `default` instance", so nothing that reads it needs to change.

The management status view (`status_view`, `gateway/mod.rs:1579`) keeps `"model"` (the metrics model status of
`default`) and gains `"instances"`. The 0.1.7 Settings page therefore shows the same thing it showed before.

### 4.6 New routes and codes

| Route | Meaning |
| --- | --- |
| `GET /plinth/v1/instances` | Every instance: definition + state + port + pid + last exit. |
| `POST /plinth/v1/instances/<alias>/start` | Start it (idempotent: already running → 200 with the state). |
| `POST /plinth/v1/instances/<alias>/stop` | Stop it (waits for `CleanupPhase::Done`, like `Supervisor::stop`). |
| `POST /plinth/v1/instances/<alias>/restart` | Saved instance: `200` with `stop` and `start` results on success. Temporary workbench route: `409 instance_invalid` before stop. |
| `GET /plinth/v1/instances/<alias>/logs?lines=80` | The tail from `last_run.run_dir`, `log_tail`'s own reader. |
| `POST /plinth/v1/instances` | Create a definition: `201` with the created record, sent only after the routing map has been rebuilt (§4.1). `409 instance_alias_conflict`, `400 instance_invalid`. |
| `DELETE /plinth/v1/instances/<alias>` | Remove a stopped definition: `200` `{"removed": true}`. `409 instance_running`, `404 instance_unknown`. |
| `POST /plinth/v1/instances/migrate` | The manual form of the eager migration (§6.3, §7's `plinth instance migrate`): body `{"no_hash": bool}`, `200` with `{created, alias, backup_dir, notes, reason}` — `created` only when `default.json` was written, and only after the routing map has been rebuilt. |
| `POST /plinth/v1/instances/<alias>/engine` | Choose the installed build a **stopped** instance runs (issue #313): body `{"build": "<folder or version>"}` / `{"build_dir": "engines/<engine>/<folder>"}` to pin, or `{"follow_active": true}` to follow the active build. `404 instance_unknown`, `400 instance_invalid` for a build that is not installed, `409 instance_running` while it runs. Nothing is installed or imported, and the answer carries the updated definition. |

**Temporary workbench routes.** With instance routing enabled (off by default), a desktop workbench launch can
publish a session-only route. It has no saved launch definition, so the management API cannot restart it.
`POST /plinth/v1/instances/<alias>/restart` returns `409` with `error.code` set to `instance_invalid` **before**
stopping the runner or clearing its queue. The same process keeps serving the published route on the same port.
`error.params.detail` reads `this temporary route has no saved launch; reload it from the workbench`.

Reload the model from the workbench to apply launch changes. To take the route offline, use
`POST /plinth/v1/instances/<alias>/stop`. For a saved instance, `restart` still stops the runner and starts it
from its saved definition. A successful response includes the separate `stop` and `start` results.

**Create and remove: two routes, one acknowledgement.** The single-writer rule of §4.1 makes the gateway the only
writer while it runs, so the management API needs exactly these two definition routes, with these answers:

* `POST /plinth/v1/instances` → `201` with the created record. `409 instance_alias_conflict` when the `alias` or the
  `model_alias` is already claimed (§4.1); `400 instance_invalid` for a definition that cannot be accepted (bad alias
  syntax, a model id that does not resolve, an unknown field). The `201` is sent **only after the routing map has been
  rebuilt**, which is exactly the read-your-writes acknowledgement point: a request naming the new ID, issued after
  the `201`, cannot be answered `model_not_found`.
* `DELETE /plinth/v1/instances/<alias>` → `200` with `{"removed": true}` when the instance is stopped and its record,
  with the IDs it claimed, is gone from the map. `409 instance_running` when it is `running` or `starting`: Plinth
  never stops an instance in order to delete it — the person stops it first (`POST …/stop`), then removes it.
  `404 instance_unknown` when no record declares that alias.
* **Editing an existing definition (`PUT`/`PATCH`) is out of scope for 0.1.9.** No route accepts a changed definition:
  a change is a `remove` followed by a `create`, and nobody should assume an edit path that would have to be
  acknowledged against a live instance. The one exception is the build choice (`POST …/engine`, issue #313): it
  changes only `engine.version`/`backend`/`commit`/`build_dir`/`follow_active`, refuses a running instance, and never
  touches the model, the launch parameters or the IDs.
* `plinth instance create|remove` uses **exactly** these two routes and waits for the same acknowledgement (§7). It
  never reports success at the moment the file was written.
* `POST /plinth/v1/instances/migrate` is the same rule for §7's `plinth instance migrate`: while a gateway runs, the
  migration is a command to it (it writes `default.json` when the library has none, §6.3), and the `200` comes only
  after the routing map has been rebuilt. It adds no other write and no way to edit a definition.

Every state-changing route needs the local management proof from another task on this PC, exactly like
`/plinth/v1/models/load` (`crates/plinth-runtime/src/local_peer.rs`; the CLI already signs with `send_signed`).

New message codes (the table is `crates/plinth-core/src/msg.rs`, macro at `msg.rs:33`, e.g. `NoModelRunning`
`msg.rs:191`, `AnotherModelLoading` `msg.rs:220`):

| Code | Status | Meaning |
| --- | --- | --- |
| `instance_unknown` | 404 | No instance with that alias (path form). |
| `instance_not_running` | 503 | The instance exists and is stopped. |
| `instance_failed` | 503 | It is `failed`; carries `detail` = the engine's own line, verbatim. |
| `instance_starting` | 503 | It is starting and the queue wait ran out; carries `alias`. |
| `instance_stopping` | 503 | It is being stopped; every waiter is answered at once rather than after its timeout (§5.2). |
| `instance_busy` | 429 | The queue is full (a fifth waiter) or the wait timed out on a running instance. `Retry-After: 5`. |
| `model_not_found` | 404 | An explicit `model` names no ID in the map, with two or more instances (§4.1 rule 5); carries `id` and `known`. Existing code (`msg.rs:195`) that gains the `known` parameter. |
| `gateway_locked` | 409 | Another process holds this library's gateway lock (§8); carries its `pid` and `gateway_port`. |
| `instance_port_unowned` | 409 | The listening socket on the assigned port is not this launch's, after one re-allocation (§3); carries `alias`, `port` and `pid`. |
| `instance_unreadable` | 409 | The definition file cannot be used (§1.5); carries `detail`. |
| `instance_alias_conflict` | 409 | Alias or `model_alias` already taken — at create time, and again by the routing map when two records claim one ID (§4.1). |
| `instance_invalid` | 400 | The definition cannot be accepted on `POST /plinth/v1/instances` (bad alias syntax, unresolvable model id, unknown field); carries `detail`. |
| `instance_invalid` | 409 | Management `restart` cannot recreate a temporary workbench route. The running instance stays online. |
| `instance_running` | 409 | `DELETE /plinth/v1/instances/<alias>` on a `running` or `starting` instance: it is never stopped to be deleted; carries `alias` and `state`. |
| `instance_model_mismatch` | 422 | The file's content is not the recorded `sha256` (§1.3). |
| `instance_restart_exhausted` | 503 | The crash policy gave up (§2.4). |
| `instance_orphaned` | 409 | The record says it was running, no process here owns it (§2.6). |

Each code needs its keys in both UI catalogs: `crates/plinth-core/tests/i18n_catalogs.rs` fails the build when a code
has no English and Chinese template, when a declared parameter is unused, or when a template reads an undeclared one.
Adding a code is therefore a three-file change (table, both catalogs), and 0.1.9 must budget for it.

---

## 5. Queueing and backpressure

A two-instance gateway can now be asked for more than the machine can do at once, and a single-slot engine (the
default for every engine here; Plinth never sets a slot count itself) answers the second concurrent request slowly or
not at all. The gateway's job is to be honest about it, not to shrink the model.

### 5.1 One execution slot, four waiters, per instance

* **Exactly one execution slot.** One permit, held from admission to the end of the response stream (the
  `LogGuard`/`InFlight` drop already brackets exactly that, `crates/plinth-engines/src/metrics/mod.rs:427`
  `begin_request`). Plinth never sets a slot count on an engine and never guesses one: one in-flight request per
  instance is the assumption, no launch option exposes slots today, so it is not configurable in schema 1 either.
* **At most four waiters behind it**, FIFO, `queue.waiters` (default 4, `0..=4`). Four is where a person's "it is just
  slow" turns into "something is wrong": the bound is what keeps the worst case honest (`4 × queue.wait_secs` before an
  answer) and what stops a misbehaving client from turning a one-slot engine into an out-of-memory event.
* **A fifth waiter is refused, not queued**: `429 instance_busy` with `Retry-After: 5`. Nothing in this design holds an
  unbounded queue in memory, and the client learns at once instead of after a timeout.
* The slot is a `tokio::sync::Semaphore` with one permit (fair, cancel-safe); the waiters are `oneshot` senders in a
  `VecDeque` behind the same mutex as the counters, so a waiter can be answered in order and removed in the same step.
* The queue is per instance: a busy `default` never delays a request for `coder`, and each instance has its own four
  places.

### 5.2 The wait: timeout, cancellation, release

| Event | What Plinth does | What the client sees |
| --- | --- | --- |
| slot free | forwarded at once | the engine's answer |
| slot taken, fewer than 4 waiters | waits in FIFO for at most `queue.wait_secs` (**default 30**, `1..=600`) | the engine's answer |
| four waiters already | refused at once | `429 instance_busy`, `Retry-After: 5` |
| wait expired, instance `running` | leaves the queue; the slot was never its | `429 instance_busy`, `Retry-After: 5` |
| wait expired, instance `starting` | leaves the queue | `503 instance_starting`, `Retry-After: 5` |
| **client disconnects while waiting** | answered-and-dropped in the same step: no slot was held, so nothing is released, and no later request waits behind a person who left | — |
| **client disconnects after being forwarded** | the upstream body is dropped, which closes the connection to the engine; the slot is released when the upstream response ends, or at `CANCEL_GRACE_SECS` (**5**) if the engine holds the connection open | — (`cancelled` in the access log) |
| instance **stopped** while requests wait | every waiter is answered at once; no queue survives the state change | `503 instance_stopping`, `Retry-After: 5` |
| instance **crashed** while requests wait | same, with the engine's own line | `503 instance_failed`, `detail` = `last_exit.line` |
| instance is `failed` on arrival | no queue at all | `503 instance_failed` immediately |

Rules:

* **A timed-out or cancelled waiter returns its place, not the slot**, because the slot was never its: admissible, then
  running, is the only order, and a request that never ran releases nothing. The queue is a FIFO of `oneshot` senders;
  a drop (client gone, timer fired, instance stopped) removes the entry in the same step that answers it, so there is no
  ghost waiter holding a later request behind an empty chair.
* **A state change fails the queue fast.** `instance_stopping` and `instance_failed` are answered when the state
  changes, never discovered by a timeout: a person who stops an instance must not wait 30 seconds per waiter to see it
  stop.
* **A request that was admitted runs to completion.** Nothing evicts it, nothing cancels it to make room, no queue
  entry ever interrupts a generation. That is today's rule for model switching (`Code::SwitchBusy`: "switching never
  interrupts a request", `autoload.rs:37-42`) raised to a gateway invariant.
* **`CANCEL_GRACE_SECS` is the honest part.** Plinth has no cancel API to hand an engine (§10.2 — not requested, and it
  must not be invented here), so closing the connection is all it can do; the engine may keep generating until its own
  write fails. The slot is held for at most the grace period, the `cancelled` counter records it, and the document says
  so rather than pretending the engine stopped.
* `Retry-After: 5` is `RETRY_AFTER_SECS` (`autoload.rs:74`; `retry_after`, `manage.rs:66`; the header is written by
  `retry_after(&mut r, …)`, `gateway/mod.rs:1041`), the same number the auto-load refusals already use.

**The counters the gateway exposes.** One source, three views (`/health`, `GET /plinth/v1/instances`,
`plinth instance list --json`, plus the access log):

| Counter | Where it appears | Meaning |
| --- | --- | --- |
| `queued` | `instances[].queue.queued` in `/health`, `/plinth/v1/instances` and `plinth instance list --json` | requests waiting right now |
| `in_flight` | the same places (`queue.in_flight`) | 0 or 1 — the execution slot |
| `refused` | `queue.refused_total` per alias, in `/plinth/status` and `instance list --json` | monotonic, by `reason`: `busy` \| `starting` \| `failed` \| `stopping` |
| `cancelled` | `queue.cancelled_total` per alias | waiters and forwarded requests the client abandoned |
| `wait_ms` | `/plinth/status` (p50/p95 over a rolling window) and the access log line | a queue that is always full without ever refusing |

These are the only numbers §5 needs, and they answer the only three questions a person has — "is it busy, is it stuck,
who is hammering it". Each is a counter the gateway already has a place for (`LogGuard`/`begin_request`, the metrics
module). None of them measures the machine, so none can become the admission estimate §9 forbids.

### 5.3 Auto-load stays, per instance

With two instances the existing request-driven start keeps its meaning **inside** one alias:

* the alias is `stopped`, its `auto_load` is `allow`, the request is one of the four inference POSTs → start it, the
  request joins the single flight (today's `Flight`/`LoadState`, `autoload.rs:187-360`), and its answer is the
  504-or-forward of §4.4;
* the same alias is already `starting` for another request → join that flight (today's behaviour);
* another alias is `starting` → **nothing happens to it**; this request's alias is served on its own;
* `switch_on_request` (`autoload.rs:90-94`, defaulted **on** at `autoload.rs:110`) may no longer stop a running model to load another one.
  In 0.1.9 that switch is dead for cross-instance decisions: two instances is the answer to "I need another model",
  and an automatic eviction is forbidden (§9). It does not survive in any form — no instance field, no gateway
  setting, no migration line (§6.2, §11 question 4).

---

## 6. Migration from 0.1.x

### 6.1 Inputs (read, never written)

| Source | What it tells us |
| --- | --- |
| `%APPDATA%\Plinth\settings.json` (`PLINTH_DATA_DIR` overrides, `settings.rs:105-115`) | `active_library` (`settings.rs:252-262`) and `gateway_port`. |
| `%APPDATA%\Plinth\desktop-ui.json` | `current_model: {repo, revision, file?}` — the model the app had selected (`settings.rs:131-133`; read at startup by `crates/plinth-desktop/src/real/lifecycle.rs:78`). |
| `<library>/models/<owner>/<repo>/<rev>/plinth.model.json` | The model's saved `auto_load`, `profiles`, `default_profile` — alias, preset, context, GPU layers, MoE layers, devices, tuning, `extra_args` (`modelmeta.rs:1-30`, `modelmeta.rs:78-121`). |
| `<library>/autoload.json` | `timeout_secs`, `idle_unload_minutes`, `allow_remote`, `switch_on_request` (`autoload.rs:68-94`, defaults at `autoload.rs:110`). Only the first two are still read after 0.1.9, and only the way §6.2 describes. |
| `<library>/derived/.model-digests.json` | A content hash for the model file, if one was already read (`model_digest.rs:1-25`). |

### 6.2 What is written

Exactly one file, and only if it does not exist yet:

`<library>/instances/default.json`, with

* `model.library_id` / `model.name` from `current_model` (the file it names, or the only model in that folder);
* `model.sha256` from the digest record; if there is none, the model is hashed once at migration time (the same
  `model_digest::ensure` a start would use) — a 30 GB hash takes minutes, so the CLI says so and `--no-hash` defers it
  (the record is then written without a hash and the first start fills it in);
* `launch` from the model's `default_profile`, else the model's plain defaults (what 0.1.7 used when nobody chose a
  profile: `resolve_launch`, `modelmeta.rs`);
* `model_alias` = the profile's `alias` if it has one, else the model name — **exactly what 0.1.7 put in
  `Endpoint.alias`** (`llama_cpp/mod.rs:433`), so no existing client has to change its `model` field. This is the first
  half of the routing compatibility of §4.1: the old name becomes a real ID in the map, so it is routed by rule 2 and
  never needs the one-instance fallback of rule 4;
* `auto_load` from the model's `plinth.model.json` (default `deny`). `auto_load = allow` is the person's authorisation
  to start this instance from a request, and nothing else is consulted (§9, invariant 1);
* `keep_warm` — the old `idle_unload_minutes` decides the **mode**, on `default` only:
  `0` or absent → `{"mode": "manual", "idle_unload_minutes": 0}` (nothing is ever unloaded); `> 0` →
  `{"mode": "auto_unload", "idle_unload_minutes": <the old value>}`, so an install that had idle unload on keeps
  exactly what it had, as the one automatic stop of that one instance (§9, invariant 2). No other instance ever gets
  `auto_unload` from the migration, and there is no global idle timer left to seed it from;
* `schema` = `1`, `restart.mode` = `no`, `queue` = `{"waiters": 4, "wait_secs": 30}` — the defaults of §1.2, spelled
  out in the file the migration writes rather than left implicit.
* `engine.version` / `engine.backend` / `engine.build_dir` name the best installed build of the engine a plain 0.1.7 load would have used; when no build is installed, the migration writes all three as `null` (no build selected yet, §1.2) — never a sentinel version for a folder that does not exist.

**Two old values are gateway settings, not instance fields, and the migration does not move them.** They describe who
may ask and how long a request waits on the gateway, so they live in the data folder's `settings.json`
(`settings.rs:105-115`, `SETTINGS_SCHEMA`) under `gateway`, and they are resolved as: the new key, else
`<library>/autoload.json`, else the 0.1.7 default. `autoload.json` is never edited (§6.3), so a first run behaves as
0.1.7 did — which is the whole point of shipping 0.1.9 without a new UI.

| Old value (`<library>/autoload.json`) | New setting | If the old value is absent | Why it is not per instance |
| --- | --- | --- | --- |
| `allow_remote` (default `false`, `autoload.rs:110`) — a request from another device may auto-load | `gateway.auto_load_remote` | `false`: a remote/LAN request may not start an instance, exactly 0.1.7's default | It decides *who may ask*, not *what may be started*; the per-instance half is `auto_load`, and both must agree, as `remote_allowed` does today (`autoload.rs:212`) |
| `timeout_secs` (default `120`, `autoload.rs:84`) — how long a request waits for a model to become ready | `gateway.auto_load_wait_secs` | `120`: the code default, unchanged | It bounds one request's wait for a start, which is a gateway decision. The per-instance `queue.wait_secs` (§5.2) is a different clock and is **not** seeded from it |

**`switch_on_request` has no successor.** The old flag (`autoload.rs:90-94`, default **on**) let a request stop the
running model and load the one it named. 0.1.9 removes cross-instance switching (§5.3), so there is nothing left for
the value to mean: no instance field, no gateway setting, no migration line, and nothing reads it. A migrated install
that had it on gets no replacement; the first time somebody wants the other model, they start the other instance.
Saying this explicitly is the point — a flag nobody reads is worse than a missing one, because the next person looks
for it, and a flag that came back as "stop that instance" would contradict §9's invariant 2.

### 6.3 Rules

* **Idempotent.** The presence of `default.json` is the whole test; a second run of the migration writes nothing. There
  is no marker file to trust and no "already migrated" flag in another file.
* **Backup first.** Before the first write, copy `settings.json`, `desktop-ui.json` and `<library>/autoload.json` into
  `<library>/instances/backup-<utc-compact>/` (copies; the originals are not touched). If the copy fails, the migration
  does not write anything and says why.
* **Nothing is lost and nothing is rewritten.** No 0.1.x file is edited, moved or deleted by the migration — not even
  `current_model`, which stays the desktop UI's own record until the UI is redesigned.
* **Nothing to migrate is a normal outcome.** No `current_model`, no library, or no model files: nothing is written and
  the CLI/API say `instance_migration_skipped` with the reason. `/v1` then behaves exactly as 0.1.7 (503
  `no_model_running`) until somebody creates an instance.
* **Never adopt a running 0.1.x engine.** If something already answers on the gateway port, the migration does not stop
  it, does not ask it to stop, and does not claim its port. `plinth`'s local client already refuses to talk to a program
  that cannot prove it is Plinth (`instance.rs`, `PeerError::Unverified`); the migration adds nothing there. The library
  gateway lock (§8) is what stops the second Plinth from becoming a gateway at all, on any port.
* **A corrupt `plinth.model.json` does not stop it.** The model's entry may carry `settings_error` (already the case
  in the listing); the migration then uses the plain defaults and says so, rather than refusing to create `default`.

### 6.4 What the 0.1.7 UI sees afterwards

`/plinth/v1/models/load` and `/plinth/v1/stop` keep their request/answer shapes and drive `default`:
`POST /models/load {model, alias, preset, context, …}` (`manage::LoadRequest`) → stop/start `default`;
`POST /stop` → stop `default`. `GET /plinth/v1/status` still carries `backend` and `model`. In other words: the old UI
cannot tell that anything changed, which is the whole point of shipping 0.1.9 without a new UI.

---

## 7. CLI surface

New command group in the CLI crate, next to `models_cmds.rs` (`crates/plinth-cli/src/models_cmds.rs:164`):

```
plinth instance list   [--library <dir>]
plinth instance show   <alias>
plinth instance create <alias> --model <library-id> [--engine …] [--build …] [--follow-active]
                                [--preset …] [--context N] [--devices auto|cpu|N[,N]]
                                [--extra-arg ARG]… [--autoload allow|deny] [--model-alias NAME] [--keep-warm]
plinth instance engine <alias> [--build <folder|version> | --follow-active]
plinth instance remove <alias> [--yes]
plinth instance start  <alias> [--wait-secs N]
plinth instance stop   <alias> [--wait-secs N]
plinth instance restart <alias> [--wait-secs N]
plinth instance logs   <alias> [--lines N]
plinth instance migrate [--no-hash]
```

Design points:

* **Definition commands and lifecycle commands are different animals.** All of them take `--library`, `PLINTH_LIBRARY`,
  else the app's library (the `LibraryArgs` convention, `crates/plinth-cli/src/engines.rs:32-34`). `list|show` read the
  files under `<library>/instances`. `create|remove|migrate` **ask the running gateway** first — they are commands to
  it, and they return only after it acknowledges that the routing map has been rebuilt (§4.1, §8) — and write the files
  themselves only when no gateway answers, in which case the next gateway start loads them. `start|stop|restart`
  **ask the gateway** (`/plinth/v1/instances…`, signed with `instance::send_signed`), because the gateway process owns
  the processes (§2.3). `list` merges both: the files, plus what the gateway reports, or `state: "stopped"` when
  nothing answers. `logs` reads the record's `last_run.run_dir` from disk and only asks the gateway which run is
  current.
* **`create` never starts anything.** It validates (alias syntax, conflict, model resolvable, engine build present) and
  writes the definition (through the gateway when one runs); starting is a separate, explicit command — the same split
  as `models load` vs `models fit`. **An installed engine build is a requirement of `create`**, because what it writes is
  something it means to run: a library with no build of the named engine refuses at create time with `no_build` and exit 2.
  The all-null engine triple (§1.2, §6.2) still exists and stays valid — but only for a record the **migration** wrote when
  it found no build; a `start` on such a record is the structural "no installed build" block (§9), never a create-time
  error, and no build is invented for it.
* **`--json` for every command.** One object on stdout with `"schema": 1` through `out::with_schema`
  (`crates/plinth-cli/src/out.rs:65`), errors as `{"schema":1,"error":{"code","params","message"}}` on stderr
  (`out.rs`), and a command that waits prints `{"event":"progress"|"note"}` lines. Same contract as every other command
  (`docs/cli-for-agents.md`).
* **Shapes** (stable, tested by `crates/plinth-cli/tests/`):

```json
{"schema":1,"library_used":{"path":"…","source":"flag"},
 "instances":[{"alias":"default","model_alias":"Qwen3-0.6B-Q8_0","state":"running","port":51423,"pid":4812,
               "engine":"llama_cpp","build":"b12971-cuda12","model":"Qwen/…/Qwen3-0.6B-Q8_0.gguf",
               "model_sha256":"9f2c…","since":"2026-12-11T06:12:05.002Z",
               "queue":{"in_flight":0,"queued":2,"waiters":4,"refused_total":0,"cancelled_total":0},
               "last_exit":null,"error":null}]}
```

```json
{"schema":1,"alias":"default","state":"running","port":51423,"pid":4812,"ready_ms":8412,
 "run_dir":"…/runs/20261211-061203-llama_cpp-default","notes":["…"]}
```

* **Exit codes** — the table in `out.rs:23-37`, no new numbers:

| Situation | Code |
| --- | --- |
| done (including "already running") | 0 (`OK`) |
| the start failed: the launch answered `Failed`, the engine crashed, the port's owner could not be proven (§3), or the gateway could not be asked | 1 (`ERROR`) |
| the start was blocked before anything started — by Plinth's own pre-spawn checks (unreadable definition, digest mismatch, missing build, alias conflict) or by `Blocked` from the launch (a format or hardware the build proves it cannot take, §9 invariant 5) | 2 (`CHECK_FAILED`) |
| no such alias, no instance file, nothing answers at the gateway | 3 (`MISSING`) |
| the alias is running/starting and the operation needs it stopped (a `create` over a running alias) | 4 (`BUSY`) |
| Ctrl+C while waiting for `running` | 5 (`CANCELLED`) |
| bad flag or value | 64 (`USAGE`) |

* **The exit code names the category of the error, not where it was noticed.**
  `launch(…) -> ContractResult<LaunchSpec>` (§10.1 #2) answers `Ok`, `Blocked` or `Failed`, and each keeps its own
  code even when the answer came from inside an engine adapter. `Blocked` is a structural refusal — the build saying
  it cannot read this format, or that it cannot run on this hardware (§9, invariant 5) — and it is exit code 2
  (`CHECK_FAILED`), the same code as Plinth's own pre-spawn checks (unreadable definition, digest mismatch, missing
  build, alias conflict), because in both cases the alias was never started and the reason is what a person reads.
  `Failed` is a launch that could not be constructed — an error, not a refusal — and it is exit code 1 (`ERROR`),
  carrying the engine's own text. In both branches no child process is started and the supervisor released the port
  reservation (§3), so `plinth instance start <alias>` can be retried at once, and the engine's text is shown
  verbatim, never re-worded (§9, invariant 6).
* **`plinth run` keeps working, unchanged.** It becomes "create-or-update `default` from these flags, then start it":
  the same flags (`--alias`, `--context`, `--devices`, `--extra-arg`, `--preset`, `--build`, `--engine`), the same
  `{"event":"ready",…}` line, the same foreground behaviour (Ctrl+C or `plinth stop`), the same gateway address. One
  difference in behaviour worth stating: because it now writes the `default` instance file, `plinth run` leaves a
  definition behind that `plinth instance start default` can bring back without repeating the flags.
* `plinth stop` keeps its meaning for the whole gateway (`/shutdown`) and `--model-only` stops `default` (as today);
  `plinth instance stop <alias>` is the per-instance one.

---

## 8. Isolation and failure

**One instance crashing must never take down the gateway or the other instance.** What that costs, per shared owner
from §0:

| Shared today | Becomes | Why |
| --- | --- | --- |
| `Supervisor::current` | one slot **per alias** (`HashMap<alias, Instance>`), one exit watcher per instance, one `CleanupPhase` each | a crash records state on its own slot and releases only its own model locks |
| `EngineHost::op` (one mutex for all starts/stops) | one operation lock per alias, plus a short library-wide lock only for file writes (§1.4) | a 30-minute load of `coder` must not block stopping `default` |
| `Gateway::set_backend` | `set_backend_for(alias, …)` / `BackendHandle::clear(alias)`; the "clear before stop" calls at `host.rs:667` and `host.rs:1040` become per alias | a stop of one instance must not erase the other's route |
| access log | one gateway-wide file (§2.5) | two instances cannot share one run folder |
| metrics pid source (`metrics/mod.rs:288`) | pid sets per alias; `model_status()` keeps reporting `default` | the sampler must attribute CPU/VRAM to the right instance; the 0.1.7 UI reads `model` |
| auto-load `Flight`/`LoadState` | per alias | one loading model must not refuse another alias' requests |
| idle timer | per alias (and off by default) | §9 |

Also per instance, and never shared: run folder, `JobObject`, model `FileLock`s, port, queue, `RunInfo`.
`NEXT_GENERATION` (`host.rs:229`) stays a process-global counter on purpose: a generation must be unique across
instances so a stale event can never be mistaken for a newer instance's.

**One gateway per library, proven by a lock rather than by a port.** `bind_checked` can only refuse a second gateway
that picked the *same* port; two processes configured with different `gateway_port` values both bind happily and both
start engines for the same instance record — two owners, one model file, two pids, and no way for a client to know which
one answers. So "this process is the gateway for this library" is a **library-level lock**, held for the process'
lifetime:

* the file is `<library>/instances/.gateway.lock` (§1.1), taken with an exclusive `try_lock()` on the open handle — the
  same platform lock the crate already uses (`plinth-runtime/src/filelock.rs`), held and never released between writes,
  unlike the per-write `.lock` of §1.4;
* the holder writes `{pid, started_at, gateway_port}` into it (best effort, for diagnostics and for the CLI to find it);
  the **lock** is the proof, never the file's content, because a crashed process leaves the content behind and only the
  kernel drops the lock;
* a second process that wants to be a gateway for this library fails the `try_lock` and **refuses to become one**: it
  starts no engine, publishes no route, and does not write an instance record through a start. It answers
  `409 gateway_locked` with the holder's pid and port, and the CLI's lifecycle commands (`instance start|stop|restart`,
  `stop`) **ask the running gateway** at that port through the management API, verifying with the local peer proof
  (`local_peer.rs`, `instance.rs` `send_signed`). §2.3 already said the gateway process owns the processes; this is the
  lock that makes it true instead of assumed;
* **the lock file, and what a second process prints.** The file is `<library>/instances/.gateway.lock` (§1.1); the holder
  writes `{"schema":1,"pid":…,"started_at":…,"gateway_port":…}` into it for diagnostics and so a person can find the
  running gateway, and the CLI's commands reach it at that recorded port, which is how the refusal points at the right
  one when the two processes were configured with different `gateway_port` values. The refusal is `409 gateway_locked`
  (§4.6) and one sentence: *"another Plinth process (pid 4812) is already the gateway for the library …: it holds
  …/instances/.gateway.lock, and its gateway listens on http://127.0.0.1:17870. … Ask that gateway instead (the `plinth
  instance …` commands do), or stop it first with `plinth stop`."* When the holder has not written its pid and port yet
  (or the text cannot be read), the sentence says that instead of guessing them. A gateway that ends **without**
  releasing the lock — a crash, a kill — leaves that text behind; the next start finds the lock **free** (the kernel
  dropped it with the process), reclaims it at once and says so: *"… still named the gateway of pid 4812 on port 17870,
  yet no process holds its lock any more: that gateway ended without releasing it, so this one reclaimed it. The lock, not
  the pid written in the file, is the proof — a pid can be reused."* No process is ever asked whether the pid in the file
  is alive, and nothing waits for one. A clean stop leaves neither a lock nor a text to reclaim, so the next start is
  simply a start;
* **"is a gateway running?" is the lock plus the port, and the answer says which one said it.** `plinth instance list
  --json` carries `"gateway": {"running": true, "told_by": "lock", "pid": 4812, "port": 17870,
  "url": "http://127.0.0.1:17870", "port_answers": true}`. `told_by: "lock"` means this library's lock is held — this
  library has a gateway, on whatever port it listens, and its reported state is the one that counts; `"port"` means only
  the configured port answered, which is a gateway serving *another* library, not this one, and it decides nothing here
  (`running` is then `false` and the command writes a definition itself, saying so); `"none"` means neither answered. A
  lock that is held while nothing answers at its port is a refusal with the cause named, never a licence to write behind
  the holder's back;
* it holds when the two ports differ, which is the case a port check misses, and it holds across the CLI, `plinth run`
  and the desktop app, which is the case that matters. **The lock also decides who writes a definition:** while a
  gateway holds it, definitions are written only *through* that gateway — `plinth instance create|remove|migrate` are
  commands sent to it over the management API, and each returns only after the gateway acknowledges that the routing map
  has been rebuilt (§4.1), never after a bare file write. A second process that wants to change a record asks the
  gateway; it does not write behind its back. The write lock of §1.4 is therefore not a second writer but the guard for
  the two writes that happen when there is no gateway to ask — a `create|remove` on a library nothing serves, and a
  person's hand edit — and those are exactly the "external edits" §4.1 tolerates by mtime + size + hash instead of
  trusting.

**Tests this needs** (new, `crates/plinth-gateway/tests/instances_cross_process.rs`: a real CLI process against a real
gateway on a temporary library, no engine started — `create` writes a definition, so nothing has to run):

| Test | What it proves |
| --- | --- |
| `create_and_remove_through_gateway` | with the gateway running, `plinth instance create coder` then `plinth instance remove coder`: at **every** step `/v1/models` and the routing result agree — after the create the listing contains `coder` and a request with `"model":"coder"` reaches `coder`'s slot (503 `instance_not_running` before any start, never `404 model_not_found`), after the remove neither holds and the same request is `404 model_not_found`, and `default` answers throughout; both commands exit only after the acknowledgement, and a request issued immediately afterwards never sees the previous map |
| `cli_write_without_gateway_is_loaded_by_next_start` | with nothing running, the CLI writes the record; the next gateway start lists and routes it before its first request |
| `external_edit_visible_before_next_request` | hand-editing a record's `model_alias` under a running gateway: the ID the file now declares is listed and routable on the **next** request, and the ID it no longer declares is neither |
| `mid_write_file_keeps_old_map` | a record truncated to half its JSON, or caught between the `.tmp` write and the `replace_file`: the previous map keeps serving, `/v1/models` and routing still agree on the old content, the file is reported as unreadable (§1.5), no request is answered from the half-written record, and completing the write swaps the new map in one step |
| `unparsable_record_leaves_others_routable` | one unparsable file keeps every other alias listed and routable, and the map version does not change until that file parses |

The library lock's own tests are smaller and live next to the code — `crates/plinth-engines/tests/instances_gateway_lock.rs`
(the lock itself, in one process, with two handles of the same file) and `crates/plinth-cli/tests/instances_cli.rs` (real
`plinth serve --instances` processes over one throw-away library):

| Test | What it proves |
| --- | --- |
| `a_second_gateway_on_another_port_refuses_and_the_first_keeps_serving` | two gateways over one library with **different** ports: the second exits with `gateway_locked` and a sentence naming the first's address, starts nothing and leaves nothing listening; the first keeps listing and routing, and `list --json` says `told_by: "lock"` |
| `a_crashed_gateway_is_reclaimed_with_a_message_and_the_next_start_serves` | a gateway that was killed leaves its text and a free lock: the next start reclaims it at once (no hang, no pid guessed alive), says which gateway it took over, and serves the definitions that were already there |
| `a_clean_stop_releases_the_lock_so_the_next_start_succeeds` | a clean stop releases the lock and leaves no text to reclaim: the next start is not a reclaim and serves the same library |
| `lock_contention_leaves_the_instance_files_alone` | the definitions are byte-for-byte the ones that were there before three refused starts, no `.tmp` file is left, and the library still serves what it served |
| `a_gateway_answering_for_another_library_does_not_serve_this_one` | the port answers for another library while this library's lock is free: `list` reports `told_by: "port"` and `running: false`, `create` writes the definition itself with a note saying why, `start` asks nobody, and the other library's gateway is untouched |

**Failure containment, stated as behaviour:**

* an engine crash → that alias is `failed`; `/v1` for the other alias is untouched (same client connection rate, same
  latency); the gateway process keeps its listener;
* a start failure → no state change anywhere except that alias;
* a stuck cleanup (`CleanupStuck`) → that alias refuses starts and keeps the model locked; the other alias starts and
  stops freely, and may read the **same** model file (shared locks);
* a panic inside one instance's task → the process still answers; a `tokio` task panic does not abort the runtime, and
  the exit watcher's crash bookkeeping is already independent of the caller (`supervisor.rs`, `watch`);
* the metrics sampler loses one pid set → the numbers for that alias are absent, not wrong: `pids_of` already returns an
  empty vector rather than blocking (`supervisor.rs`, `pids_of`).

**Resource numbers are display and diagnostics only.** Free VRAM, free RAM, the hub estimate, the per-instance load
hint (`MetricsService::set_load_hint`) and the live sample stream all exist to *show* what happens. None of them may
become a gate: see §9. Nothing in this design schedules instances against each other, and nothing computes "how much is
left for the second one".

---

## 9. Guardrails — invariants other code must not violate

These are stated as invariants because every one of them was, at some point, the tempting shortcut.

1. **No admission refusal on an estimate — anywhere.** Free VRAM, free RAM, the hub estimate and the per-instance load
   hint annotate, predict and warn; they never answer "no". That explicitly includes the **request-driven auto-load
   path**: `auto_load = allow` is the authorisation a person gave for exactly that instance, so a request may start it
   and the estimate's job is the same as everywhere else — warn, then launch exactly as configured. If the machine
   cannot do it, the engine says so and Plinth shows the engine's own line (invariant 6). Starting two instances that
   together exceed the cards is a legitimate, visible choice. What may still refuse is structural and only structural
   (invariant 5): `auto_load = deny`, an unapproved conversion, a missing file, a hash mismatch, an incompatible build
   or hardware. Today's `fit::check_auto` refusal is **deleted**, not narrowed (§9.1).
2. **No automatic eviction.** Plinth never stops an instance to make room for another one, never unloads one because a
   request named a different model, and never unloads one because the estimate says the second one will not fit. The
   only stops are: a person, an explicit API/CLI call, the configured `keep_warm.mode = auto_unload` on **that same**
   instance (off by default), and Plinth exiting.
3. **No automatic downgrade, and no automatic parameter change.** A start, a retry or a restart never silently changes
   what was asked for: no smaller context, no fewer GPU layers, no CPU plan, no different build, no different
   quantisation, no dropped extra argument. This has **no exception**, including the auto-load path:
   `cpu_fallback`/`force_cpu` (`autoload.rs:450-455`) runs in no 0.1.9 path at all. If the launch as configured cannot
   run, the answer is the engine's own failure, not a quietly different launch. The one launch that may differ is
   `retry_launch` (`adapter.rs:241`), and only when **the person confirms the changed parameters in that start**: the
   CLI or the API offers the retry, the person accepts it, and the note says what changed. It never runs on a crash
   restart (§2.4), never in the request-driven auto-load path, and never anywhere nobody is looking.
4. **No background conversion, deletion or move.** Nothing converts a model, deletes a derived folder, moves a file or
   garbage-collects a blob while nobody is watching. A conversion happens only inside an explicit prepare/start the
   person asked for, with the approved write cap (`PrepPlan::write_cap`), and stays visible; `cas gc --delete` and
   `library remove` stay explicit commands with their own flags (`crates/plinth-cli/src/main.rs`).
5. **Only structural blocks may refuse a start.** Exhaustive list: the model file is missing; its content is not the
   recorded hash; the format is not one the chosen engine reads (a `.basalt` pack given to llama.cpp — a **proven**
   `No` from the capability answer, never an `Unknown`, §10.1 #6); no installed
   build matches the engine and the hardware; the definition file cannot be read (§1.5); the alias or ID is taken (§4.1);
   the previous cleanup is stuck (the model's files are still locked by processes Plinth cannot kill — a structural
   fact, not a memory judgement); an engine that would have to convert files first *and* a conversion is not part of
   this call; and the listening socket on the assigned port cannot be proven to be this launch's after one
   re-allocation (§3) — a fact about the kernel, not an estimate.
6. **OOM and engine errors are shown verbatim.** Plinth does not read the engine's log and translate it into a verdict
   ("out of memory", "VRAM too small", "bad model"). It shows the engine's own line, its exit code and the run folder
   where the whole log is. `Error::StartFailed { reason, log_tail, run_dir }` and `Ended::Crashed { detail, run_dir }`
   (`host.rs:187-199`) are the shape; `fit.rs`'s codes are estimates for *warnings*, never a substitute for what the
   engine said.

### 9.1 Where today's code disagrees with these invariants

Stated plainly, with the decision each case now has — the design gate ruled on the estimate question and on the
downgrade question (§11 records the rest):

| Invariant | Current code | Decision |
| --- | --- | --- |
| 1 — no admission refusal | `fit::check_auto` (`crates/plinth-engines/src/fit.rs:143`) refuses an **auto-load** start when the private memory does not fit (`not_enough_ram`), and `autoload.rs:437-447` turns that into a 503 before anything starts. `fit::check` (a person's start) already only warns (`fit.rs:19-21`, and the test case at `fit.rs:1282`: "a person's start of the same model is warned, not refused"). | **The refusal is removed, not narrowed.** `check_auto` loses the `not_enough_ram` arm and `autoload.rs:437-447` loses the 503 it produces, so an instance whose `auto_load` is `allow` is started exactly as configured — the estimate warns in the log and the UI, and the engine's own line is what a person reads when it does not fit. `fit::check` is unchanged (it already warns), and no other `fit` code path becomes a gate. |
| 2 — no automatic eviction | `switch_on_request` (`autoload.rs:90-94`, default **on** at `autoload.rs:110`) stops the running model to load the one a request named. `idle_check` (`autoload.rs`, the idle timer) stops an auto-loaded model after `idle_unload_minutes`. | Cross-instance switching is dead in 0.1.9 (two instances replace it). Idle unload survives only as `keep_warm.mode = auto_unload` on the instance itself, default off (it already defaults to 0 = off, `autoload.rs:110`). |
| 3 — no automatic downgrade | `EngineAdapter::retry_launch` (`adapter.rs:241`) starts a second launch with changed parameters after a failure; today only Basalt implements it, dropping a RAM budget (`basalt/mod.rs:1875-1890`), and it is reported as a note. The auto-load path also forces the CPU plan when the estimate settles there (`cpu_fallback` → `force_cpu`, `autoload.rs:450-455`). | `retry_launch` survives **only** as a retry the person confirms inside a start they asked for ("these parameters failed; try these instead?"), reported as a note, never automatic. It never runs on a crash restart and never in a background path. `cpu_fallback`/`force_cpu` is deleted from every 0.1.9 path, so the auto-load path launches as configured like every other. |
| 4 — no background conversion | A start may convert (`host.rs::plan_and_prepare` → `adapter.prepare`), which is foreground and approved; an **update restart** explicitly refuses to convert (`Conversions::SmallRebuildOnly`, `host.rs:859` and the update restart at `host.rs:939`/`host.rs:954`). | Already consistent; the 0.1.9 restart policy must keep the `SmallRebuildOnly` rule — a crash restart is not an occasion to convert. |
| 6 — verbatim errors | Mostly consistent (`log_tail`, `Ended::Crashed.detail`, `enrich_start_failure`). The estimate's `not_enough_ram` sentence *was* a Plinth verdict, and `fit.rs`'s code names are turned into user-facing sentences in the UI. | With the refusal deleted (row 1) nothing in a start path produces a sentence in place of the engine's, and the remaining `fit` sentences stay warnings; never let an estimate sentence replace an engine's line in `last_exit.line`. |

The `needs_preparation` refusal (`fit.rs:143` `check_auto` → `autoload.rs:437-447`, `Code::NeedsPreparation => 409` at `autoload.rs:440`) is structural and stays: §9's invariant 5 names it ("an engine that would have to convert files first *and* a conversion is not part of this call"), so the code and the document agree. It is answered without starting anything because Plinth will not convert in the background — what disappears from that function is the memory judgement, not the structural one.

---

## 10. What this design needs from the Engine Contract

The minimal Engine Contract being written in parallel (trait + manifest + capability + fake engine) replaces the
"one engine, one build, one process" assumptions that `EngineAdapter`
(`crates/plinth-engines/src/adapter.rs:71-252`) carries today. This section is the exact list this design depends on,
so the two documents can be checked against each other without guessing.

### 10.1 Required in the **minimal v1** (0.1.9 cannot ship without these)

| # | Capability | Exact shape this design needs | Why 0.1.9 needs it | Today's code it replaces |
| --- | --- | --- | --- | --- |
| 1 | **Describe** | `describe(build) -> { engine_id, version, backend, commit, build_dir }`, no program run, no side effects | The instance file records the build; a start resolves the folder and must fail structurally when it is gone (§1.2; §9, invariant 5) | `BuildRef` + `InstalledBuild` (`types.rs:246-290`) read from `engine.json` (`engine_build.rs:77-130`) |
| 2 | **Launch with the port as an argument** | `launch(prepared, preset, hw, port) -> ContractResult<LaunchSpec>` — the port is a **parameter**, not a field of the prepared value; on `Err` **no child process is started**, the supervisor releases the port reservation (§3) and the error is preserved verbatim (§9, invariant 6) | An instance is `(build, model, params, port)`. Today the port is baked into `Prepared` at prepare time (`types.rs:927-940`, chosen at `llama_cpp/mod.rs:254`, stored into the endpoint at `llama_cpp/mod.rs:465`), so one prepared plan cannot be launched twice and a port retry forces a re-prepare | `Prepared.port` + `EngineAdapter::launch_spec` |
| 3 | **Health / readiness** | `health(spec) -> Ready \| Loading \| Refused(engine text)` with the health path and a timeout, the warmup request the build asks for reported **separately** (the probe's answer alone is never the publish decision), plus the "answered /health but refuses the first request" case | Two instances become ready independently; the queue of §4.4 is keyed on exactly this answer; the readiness timeout stays `DEFAULT_READY_TIMEOUT` 1800 s (`supervisor.rs:123`) | `Endpoint.health_path` + the 250 ms poll in `Supervisor::start` + `EngineAdapter::warm_up` (`adapter.rs:249-259`) |
| 4 | **Stop** | `stop(spec) -> Option<StopPlan { request, deadline }>`: optionally a graceful request (a route or a control command) and how long to wait before the kill. `None` means "kill the process tree", which is what happens today | Plinth must be able to stop one instance without touching the other, and must say in the log which of the two ways it used | none: `child.start_kill()` + `JobObject::terminate` (`supervisor.rs`, `watch`; `job.rs:404`) |
| 5 | **Device set** | `device_set(prepared, hw) -> { requested, effective: Vec<index> \| Unknown, why }`, read-only variant included | Diagnostics and warnings **only** (§9, invariant 1). The instance file records `devices`; the effective set is what a UI shows and what a warning names. Never a gate | `EngineAdapter::gpu_plan` → `gpuplan::GpuPlan` (`adapter.rs:144`) |
| 6 | **Capabilities** | `capabilities(build) -> { side_inputs, extra_args: Accepted\|Refused, model_formats: Yes \| No(reason) \| Unknown, can_run_on(hw) }`, with `Unknown` never refusing | §9's structural list (invariant 5) needs two answers the contract alone can give: does this build read this format, and can it run on this hardware. Everything else (features, inference quality) is a warning | `crates/plinth-engines/src/caps` (`Cap`, `plinth-caps.json`, `Evidence`), `adapter.rs::side_inputs`, `types::extra_args` |
| 7 | **Manifest** | The engine manifest must carry: engine id, version, backend, build dir, executable, health path, whether it takes extra arguments, and its toolchain/arch — the same fields the instance file and a build listing need | `plinth instance create` validates an engine before writing a definition; a missing/incompatible build is a structural block, resolved without starting the engine | `engine.json` + `plinth-build-manifest.json` (`build_manifest.rs`), `BuildRef` |

**The publish gate is the Supervisor's, not the contract's.** `health(spec)` returns only the probe's answer (`Ready`,
`Loading`, `Refused(engine text)`), and `Readiness::Ready` means exactly "the engine says it is ready". It is **not** a
promise that warmup passed, and no code may read it as one. After the probe answers, the **Supervisor** verifies that
the listening socket on the assigned port belongs to this launch (§3), sends the warmup if the engine's contract asks
for one (row 3), and only then publishes the route. A `/health` that answers while the warmup is refused is therefore a
start that publishes nothing, and the engine's own words are what a person reads (§3's test table).

**Format support is three-state, not a boolean.** `model_formats` answers `Yes`, `No(reason)` or `Unknown` (row 6),
and only a **proven** `No` — the build, or its manifest, saying it cannot read this format, with the reason it gives —
may block a start (§9, invariant 5). `Unknown` warns in the log and the UI and the start proceeds. That "only a
proven `No` blocks" rule is about **format support alone**: §9 already states that a proven hardware or build
incompatibility may still block a start, and this paragraph neither widens nor narrows that list. A `reads()`-style
boolean is **not** a blocking condition on its own: `false` from it is an absence of evidence, which is `Unknown`, never
`No`. No estimate, and nothing else in the capability answer, refuses a start outside that structural list (§9,
invariant 1).

### 10.2 Explicitly **not** needed in v1 (and must not creep in)

| Not needed | Why |
| --- | --- |
| **Telemetry** (RSS, VRAM, throughput) from the engine | Plinth already measures per pid (`crates/plinth-engines/src/metrics/*`, NVML/`nvidia-smi`/PDH, `MetricsService::set_pid_source`) and the supervisor owns the pid set (`JobObject::pids`, `job.rs:398`). Per-instance attribution is a Plinth change, not an engine one. |
| **Queueing / scheduling / admission** | The gateway owns §5 and §9. An engine that "reserves" memory for itself would create exactly the second admission authority this design forbids. |
| **Restart / backoff / crash policy** | §2.4 is Plinth's, uniform across engines, and must stay visible in one place. |
| **Eviction / preemption hooks** | Forbidden (§9, invariant 2). No contract surface should exist for it. |
| **Estimates / fit** | Display only, and Plinth's estimator (`fit.rs`, `plinth_hub::estimate`) is calibrated per engine already. |

### 10.3 Two shape requirements, not features

1. **Values, not globals.** One `EngineHost`-level object must be constructible **twice for the same `engine_id`** in
   one process, and nothing it returns may depend on "the current instance". The port parameter (§10.1 #2) is the
   concrete symptom of the current shape; `Prepared.port` and the process-global `op` lock are the other two.
2. **The contract's errors must be pass-through.** Whatever the engine writes, the contract hands over unchanged
   (string + exit code + where the log is), so §9's invariant 6 can be honoured by every engine for free. No `Error` variant that
   means "probably out of memory".

If the contract offers anything beyond §10.1, this design does not use it in 0.1.9 — and it will not accept it in place
of §10.1.

---

## 11. Open questions for the project lead

Where the design gate has ruled, the entry says **Decided** and the text is the rule, not an option; the rest carry a
recommendation. None of them blocks writing the code for the parts that do not depend on it.

1. **Instance files per library (`<library>/instances/<alias>.json`) or one file in the data folder?**
   *Recommendation: per library.* Instances reference library-relative build folders and model ids, so a definition
   must travel with the library (`plinth library move` exists, `plinth-runtime/src/library/migrate.rs`). A global file
   would break on the second library root (`Settings::library_roots`).

2. **`schema_version: 1` or the repo's existing `"schema": 1`?** *Decided: `"schema": 1`.* Every versioned file in the
   repo already uses it (`modelmeta.rs:46`, `autoload.rs:69`, `settings.rs` `SETTINGS_SCHEMA`), the instance file
   follows them (§1.2, §6.2), and the second convention is not introduced at all — `schema_version` appears nowhere in
   the shipped format.

3. **Is `model_alias` (a second name) worth it, or should an instance have exactly one name?**
   *Recommendation: keep both.* Without `model_alias`, `plinth run --alias X` either renames the instance (breaking
   "0.1.7 clients keep working") or drops the flag. With it, `alias` is the file/routing/UI name and `model_alias` is
   the compatibility name 0.1.7 handed clients (§4.1 rule 2, §6.2).

4. **Does `switch_on_request` survive at all in 0.1.9?** *Decided: no.* It stops one model to load another on request,
   which §9's invariant 2 forbids, and with two instances there is nothing for it to improve. It has no successor at
   all — no instance field, no gateway setting, no migration line (§5.3, §6.2) — so nobody should look for one.

5. **Does the auto-load path keep refusing on `not_enough_ram`?** *Decided: no — no estimate-based refusal anywhere.*
   `auto_load = allow` **is** the person's authorisation, so the request starts the instance and the estimate only
   warns; if the launch cannot fit, the engine's own line is the answer (§9 invariant 1, §9.1 row 1). The
   `not_enough_ram` arm and the 503 it produced are removed. `needs_preparation` stays and is named in invariant 5: it
   is structural, not an estimate.

6. **`retry_launch` on a crash restart: allowed or not?** *Decided: not.* A restart repeats the launch that was
   approved; a failure keeps the instance `failed` with the engine's line. A changed parameter set is offered only
   inside a start the person is running — and applied only after they confirm it (§9 invariant 3, §2.4).

7. **Port allocation: `free_port()` + a bind-failure heuristic, or something stronger?** *Decided: something stronger.*
   Readiness is not proof that we own the port, so the supervisor proves the listening socket belongs to this launch
   (Windows `GetExtendedTcpTable`; on Linux the `/proc/net/tcp*` or `sock_diag` inode, then the `/proc/<pid>/fd`
   association with the launch's pids — a cookie or a uid names the socket, never its owner, §3), allocates under a
   reservation lock so concurrent starts never get the same candidate, retries once, and otherwise fails with
   `instance_port_unowned` without publishing a route (§3). The heuristic that read "address in use" out of the
   engine's text is dropped with it.

8. **One gateway-wide access log, or one per instance?** *Recommendation: one gateway-wide
   `<library>/logs/gateway-access.jsonl`* with an `alias` field per line. Per-instance run folders keep the engine's
   own `stdout`/`stderr`; the gateway's request log is about the gateway, and splitting it would make "who called
   what" unanswerable in one file.

9. **Should `create` allow a pinned port (`--port`)?** *Recommendation: no in 0.1.9.* A pinned port becomes a
   structural start failure whenever anything else takes it, and the `/i/<alias>/` route means nobody needs a stable
   engine port. Keep `port` a diagnostic field.

10. **Two Plinth processes over one library: refuse the second, or allow it?** *Decided: refuse the second gateway.* A
    port check is not enough, because two processes with different `gateway_port` values both bind; so the exclusion is
    a library-level lock held for the gateway's lifetime (`.gateway.lock`), and a second process refuses to become a
    gateway and asks the running one instead (§8). The per-write instance lock (§1.4) keeps its own job — file
    consistency — and is not the exclusion.

11. **What exactly is `last_exit.line`?** *Recommendation: the engine's last line that contains `error`* (the same
    selection `Ended::Crashed.detail` uses today), 4 KiB cap, plus `run_dir` for the full tail. Never a re-worded
    sentence, never a code name in its place.

12. **Does `default` get created eagerly (on the first start of 0.1.9, even when nothing runs) or lazily (on the first
    `plinth run`/load)?** *Recommendation: eagerly at gateway start, once, idempotently, with the backup of §6.3 —* so
    that the migration happens while a person is looking at the CLI output, not silently inside a first request.

13. **`keep_warm.mode = auto_unload`: keep, and is it per instance or global?** *Recommendation: keep it per instance,
    default off*, seeded from the old `autoload.json` global value for `default` (§6.2). It is the one automatic stop
    §9's invariant 2 allows, and only ever of the instance that was idle.

---

## Appendix A — what was verified in the code, and what was not

**Verified by reading the tree at `0e0d557`:** every file:line reference above, in particular the single-slot owners
in §0, the supervisor's states and cleanup protocol, `free_port` (including its own doc comment, "the port is only
reserved until the caller binds it"), the gateway's routing/streaming/error paths and its
management routes, `autoload`'s refusals and retry hint, `fit`'s warn-vs-refuse split, the per-model and per-library
settings formats and their atomic-write patterns, the CAS layout and its `has_blob`/`blob_path` API, the digest record,
the Job Object's kill-on-close, the CLI's exit-code table and JSON conventions, the existing `model_not_found` code
(`msg.rs:195`, params `["id"]`, so adding `known` is a catalog change like any other), and the i18n catalog test that
constrains new message codes.

**Not verified (no engine was started; this task is documentation only):**

* that two instances of the same model file really share the model's `FileLock`s without one of them being refused —
  the shared-lock path (`LockKind::Start` → `try_lock_shared`) is read, not exercised;
* the actual behaviour of two engines on one GPU beyond what the estimate predicts (that is the point of §9, invariant 1, but the
  numbers were not measured here);
* **port ownership**: `GetExtendedTcpTable`, the `/proc/net/tcp*`/`sock_diag` inode lookup and the `/proc/<pid>/fd`
  association walk are all new
  code (`crates/plinth-engines/src/port.rs`), so neither the proof's latency (it runs once per start, inside the publish
  gate) nor its behaviour when a listening socket belongs to a child that has already forked once is measured; nor is
  whether every engine tolerates a port that was taken between `free_port()` and its bind — the ownership proof of §3
  is a design with tests, not a measurement;
* **the library gateway lock** (§8): `plinth-runtime/src/filelock.rs` locks per file identity and only briefly, so a
  `try_lock` held for a whole process lifetime is new here, and with it the two facts it assumes — that Windows drops
  the lock when the holder dies, and that a library on a network share does not silently refuse to lock at all;
* **the queue**: the four-waiter bound, the 5 s cancel grace and the release-on-state-change rules of §5.2 were chosen,
  not measured against a real one-slot engine;
* the desktop app's exact call sequence for `current_model` beyond the read at
  `crates/plinth-desktop/src/real/lifecycle.rs:78` — the migration reads the same key, but the app's own load path was
  not traced end to end;
* the Engine Contract's current draft: the `pec-v1` worktree is at `0e0d557` with no commits of its own, so §10 is a
  proposal to align against, not a description of existing code.
