# Plinth 0.1.9: two instances at once — implementation design

**Status:** design for review, not implemented. Documentation only; nothing in this branch changes code.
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
<library>/instances/.lock                the write lock (empty, created on first use)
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
  `instance_alias_conflict` at create time;
* the migrated instance is always `default`.

### 1.2 The file (schema_version 1)

```json
{
  "schema_version": 1,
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
  "queue": { "depth": 4, "wait_secs": 30 },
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
| `schema_version` | `1` | Format version. A file whose version is **newer** than this build knows is not used (see §1.5). |
| `alias` | string | The instance's own name: routing key (§4), `/i/<alias>/` segment, file name, log tag. |
| `model_alias` | string | What clients may put in `model` for this instance (today: `Endpoint.alias`, `types.rs:944-949`, defaulted from the model name or `--alias`, `llama_cpp/mod.rs:433`). Distinct from `alias` so that `plinth run --alias X` keeps meaning what it means today. |
| `created_at`, `updated_at` | RFC 3339 UTC, ms | Same shape as `utc_iso` (`crates/plinth-engines/src/library.rs:109`). `updated_at` changes on every write. |
| `engine.id` | `llama_cpp`\|`strata`\|`polystrata`\|`basalt` | `types::EngineId` (`types.rs:15`). |
| `engine.version`, `engine.backend` | string | `types::BuildRef` (`types.rs:246`): the folder name is `<version>-<backend>` (`BuildRef::dir_name`). |
| `engine.commit` | string\|null | Source commit when known (`InstalledBuild::commit`, `types.rs:271`). |
| `engine.build_dir` | library-relative path | `Library::engines_dir`/`build_dir` (`crates/plinth-engines/src/library.rs:24-33`). Library-relative so a moved library keeps working; an absolute path would not survive `plinth library move` (`plinth-runtime/src/library/migrate.rs`). Missing folder = structural block (§9). |
| `model.sha256` | 64 hex \| null | **The model's identity.** Content hash, never a path (§1.3). `null` only for a definition written without hashing (`instance migrate --no-hash`): the first start hashes the file, writes the hash into the record and enforces it from then on. |
| `model.library_id` | string | A `LibraryModel::id` (`crates/plinth-engines/src/manage.rs`, `owner/repo/rev/file.gguf`): the locator used to *find* a candidate and for people and logs. Never sent to a remote device with an absolute path. |
| `model.name`, `size_bytes`, `shards` | string, u64, u32 | Display and a cheap pre-check before hashing; `ModelFiles` (`types.rs`, `shards[0]` is what the engine is given). |
| `launch.*` | optional fields | The launch parameters, one-for-one with `types::LaunchOptions` (`types.rs:447`) and `modelmeta::LaunchProfile` (`modelmeta.rs:78-121`): `context`, `gpu_layers`, `n_cpu_moe`, `devices` (`auto`/`cpu`/`0,1`, `hardware::Devices`, `hardware.rs:73`), cache type, Flash Attention, batch, threads, `embedding`, `extra_args` (issue #74, one argv element each), and `preset`/`profile` naming where the values came from. |
| `port` | u16\|null | The port this instance ran on **last time**. Diagnostics and log reading only; it is never reserved (§3). |
| `auto_load` | `deny`\|`allow` | May a request that names this alias start the instance? Same two values as `modelmeta::AutoLoadPolicy` (`modelmeta.rs:56-61`). Default `deny`, as today. |
| `keep_warm.mode` | `manual`\|`keep_warm`\|`auto_unload` | `manual`: whatever a person or a request did stays until somebody stops it. `keep_warm`: started at gateway start and restarted after a crash. `auto_unload`: **additionally** may be stopped when idle for `idle_unload_minutes`; off by default and *not* an admission rule (§9). |
| `restart.*` | object | Crash policy (§2.4). `mode: "no"` is the default: 0.1.7 never restarts a crashed engine, and 0.1.9 keeps that unless a person asks. |
| `queue.*` | object | Gateway-side queue for this instance (§5). |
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
  the crate uses — `plinth-runtime/src/filelock.rs:278`) held across read-modify-write. The desktop app and `plinth
  instance ...` may both write; without the lock, last-writer-wins would silently drop an instance.
* Write `<alias>.json.tmp` in the same directory, then replace the entry in one operation:
  `plinth_runtime::filelock::replace_file` is exactly this (`MoveFileExW` + `MOVEFILE_REPLACE_EXISTING` +
  `MOVEFILE_WRITE_THROUGH` on Windows, `rename` elsewhere) and is already the crate's "one operation" helper.
  `std::fs::rename` over an existing file is what `settings.rs` uses (`write_settings`, `settings.rs:~95-103`) and what
  `autoload.rs::save` uses; either is acceptable, `replace_file` is preferable because it documents the Windows flags.
* A failed write removes the `.tmp` and reports; the old file stays.
* A rename to another alias (a future `instance rename`) is write-new-then-delete-old under the same lock, in that
  order, so an interrupted rename never loses both records.

### 1.5 A corrupt file never takes anything else down

On read:

| Condition | What Plinth does |
| --- | --- |
| not JSON, wrong types, alias not matching the file name, out-of-range values | **The file is kept untouched.** The alias is listed as unusable with the parse error (`"error": "..."` in `plinth instance list --json`), `start`/`restart` on it answer `instance_unreadable` before anything starts, every other alias and the gateway work normally. |
| `schema_version` newer than this build | Same, with a sentence naming both versions: the file is not downgraded and not rewritten. |
| `schema_version` missing | Read as 1 (the only version that exists). |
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
| `starting` | `InstanceState::Starting` | The process exists, the job is assigned, the health endpoint has not answered yet. |
| `running` | `InstanceState::Ready` | Health answered; the gateway forwards to it. |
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
failed ──start (only when cleanup is Done)──▶ starting
failed(cleanup stuck) ──job empty──▶ failed (still, until a start or a stop)
running ──stop──▶ stopping ──▶ stopped
any ──Plinth exits──▶ stopped (the job object takes the processes down)
```

Rules:

* `starting → running` only when the health endpoint answered **and** the process is still alive: the existing
  publish check (`Supervisor::publish_if_alive`, `supervisor.rs:225-236`) plus `job::process_alive`
  (`crates/plinth-engines/src/job.rs:749`). A crash recorded a moment earlier is never overwritten by a late 200.
* `failed → starting` is refused while the previous cleanup has not finished (`cleanup_finished`, `supervisor.rs`, used
  by `start`), with the existing sentence "…crashed and its processes are still being cleaned up… Nothing was started."
  That refusal is per instance; it never blocks the other instance's start.
* `stopping` is terminal for a request: no new request is admitted to that alias (they queue or get 503, §5).
* There is no `paused`, no `draining`, no `restarting`: a restart is `stop` then `start` and is reported as such.

### 2.3 Who drives it

* **The gateway process owns running instances.** That is the CLI (`plinth run`, `plinth serve`, `plinth gateway`) or the
  desktop app: whatever holds `EngineHost` (`crates/plinth-engines/src/host.rs:68`). Instances live in its memory; the
  files are definitions and the last exit status.
* **The CLI's `instance start|stop|restart` asks that process**, through the management API on this PC
  (`crates/plinth-cli/src/instance.rs`, `send_signed` with the local management token; routes under `/plinth/v1/...`,
  `RouteClass::Management`, `gateway/security.rs:128`). The CLI never spawns an engine of its own: two processes each
  believing they own an instance would break §1.4 and the port story.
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

* **A restart waits for the previous cleanup.** `Supervisor::start` refuses while `CleanupPhase` is not `Done`; the
  policy maps that refusal to "not now", retries after the backoff, and does not count it as an attempt (nothing was
  started).
* **A deliberate stop is not a failure.** `EngineEvent::Stopped` (and `Ended::Stopped`) never restart.
* **Giving up shows the engine's words.** After the last attempt the instance is `failed` with
  `instance_restart_exhausted`, and `last_exit.line` + `last_run.run_dir` are what the CLI prints: the engine's own line, not
  Plinth's reading of it (§9).
* **A restart is one instance's business.** It never stops, replaces or delays another instance; it never changes the
  launch parameters (no smaller context, no fewer GPU layers — that would be a downgrade, §9).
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

**Allocation.** `supervisor::free_port()` (`supervisor.rs:33`) binds `127.0.0.1:0`, reads the kernel's port and closes.
Two properties are enough for v1:

* the kernel never hands out a port that is currently bound, so an instance's port cannot collide with the gateway's
  17870 or with an instance that is already **running** (its engine is listening);
* the chosen port is not reserved after the call, so a different process can take it in the window between `free_port`
  and the engine's own bind.

**Release.** Nothing holds the port, so "release" is just "nothing points at it any more". The gateway drops the alias →
port mapping the moment the instance stops or fails (`BackendHandle::clear_if_port`'s job today,
`gateway/mod.rs:179-190`), and a later request to that alias is answered from the state, not from a stale port. `port` in
the file is written for diagnostics only and is never used to reach an instance.

**Conflict.** Two cases, two answers:

1. *Lost race (TOCTOU, above).* The engine exits or never answers, the start fails with the engine's own log tail
   (`Error::StartFailed { reason, log_tail, run_dir }`). The instance manager retries up to `port_attempts` (3) **only**
   when the engine's own text names a bind/address-in-use failure within `bind_retry_window` (10 s), each attempt
   reported as a note; after the last attempt the failure is shown verbatim. This is a heuristic and is called one: it
   reads the engine's words, and the contract in §10 would let us do better (an explicitly injected port plus a
   readiness answer that distinguishes "cannot bind" from "crashed").
2. *Something else holds the gateway's port.* Unchanged: `bind_checked` refuses with "cannot listen on …: … (is another
   program using this port?)" (`gateway/mod.rs:332` `bind_checked`), and `plinth status`/`stop` already refuse to talk to a program
   that cannot prove it is Plinth (`crates/plinth-cli/src/instance.rs`, `peer_error`/`PeerError::Unverified`). A second
   Plinth gateway does not start on the same port; it never takes over an instance list either (§11, question 10).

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
* known but `stopped` → 503 `instance_not_running`, `failed` → 503 `instance_failed` (with `last_exit.line`);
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
(`gateway/mod.rs:1347`, `g.entry.model = v.get("model")…`):

| Request | Instance |
| --- | --- |
| `/i/<alias>/...` | `<alias>` — the path wins, `model` is ignored |
| `model` equal to an **instance alias** (case-insensitive) | that instance |
| `model` equal to a **`model_alias`** of any instance | that instance (today's behaviour: `model` matches `ActiveBackend.alias`, `autoload.rs::matches`, `autoload.rs:204`) |
| `model` empty, missing, or not matching anything | **`default`** — the same rule `/v1/models` and every 0.1.7 client already rely on |
| no instance at all (fresh install, nothing migrated) | the existing 503 `no_model_running` with its existing sentence (`gateway/mod.rs:1394-1396`) |

Rules:

* **Never invent an instance and never 404 an unknown `model`.** An unknown name goes to `default`, which keeps every
  client that sends `"model": "gpt-4o"` or a stale name working exactly as in 0.1.7 (where the field was only used for
  the auto-load match and otherwise forwarded untouched).
* Ambiguity is impossible by construction: `instance_alias_conflict` is refused at create time (§1.1).
* Matching is exact and case-insensitive on the trimmed name. No prefix, no glob, no fuzzy match: a typo must not pick
  the wrong model.
* With instances, the **auto-load/switch machinery becomes per instance** (§5.3) and can never stop one instance to
  serve another (§9, "no automatic eviction").

### 4.2 `/v1/models`

Lists **every alias** the gateway can route to, plus (when auto-load is on) the models a request may start, each with
`loaded`:

```json
{"object":"list","data":[
  {"id":"default","object":"model","owned_by":"plinth","loaded":true,"model_alias":"Qwen3-0.6B-Q8_0","instance":"default"},
  {"id":"Qwen3-0.6B-Q8_0","object":"model","owned_by":"plinth","loaded":true,"instance":"default"},
  {"id":"coder","object":"model","owned_by":"plinth","loaded":false,"instance":"coder"},
  {"id":"Qwen/Qwen3-1.7B-GGUF/main/Qwen3-1.7B-Q8_0.gguf","object":"model","owned_by":"plinth","loaded":false,"auto_load":true,"model":"…"}
]}
```

* Both names of every instance are listed (alias and `model_alias`), so a client that copies an id from the list and
  sends it back is routed where the list said.
* The existing listing logic stays the base: `models_listing` (`gateway/mod.rs:1420`) asks the running engine for its
  own `/v1/models` and falls back to the backend's alias; with two instances this is asked **per running instance** and
  the lists are merged. The extra `auto_load` entries (`autoload::api_models`) follow unchanged.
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
* If the wait is the queue's (not the load's, §5.2), the answer is 503 `instance_starting` with `Retry-After: 5`.
* Requests for **other** aliases are not delayed by a start in any way: no shared lock, no shared queue.

### 4.5 Health and status

`GET /health` and `GET /plinth/status` (`gateway/mod.rs:1278-1296`) gain `instances` and keep `backend`:

```json
{"gateway":"ok","uptime_secs":812,"backend":{...the default instance, unchanged...},
 "instances":[{"alias":"default","state":"running","port":51423,"model_alias":"Qwen3-0.6B-Q8_0","engine":"llama_cpp"},
              {"alias":"coder","state":"starting","port":51424,"model_alias":"coder","engine":"llama_cpp"}],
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
| `POST /plinth/v1/instances/<alias>/restart` | Stop then start, reported as two operations. |
| `GET /plinth/v1/instances/<alias>/logs?lines=80` | The tail from `last_run.run_dir`, `log_tail`'s own reader. |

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
| `instance_busy` | 503 | The queue is full or the wait timed out on a running instance. |
| `instance_unreadable` | 409 | The definition file cannot be used (§1.5); carries `detail`. |
| `instance_alias_conflict` | 409 | Alias or `model_alias` already taken. |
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

### 5.1 Bounded queue per instance

* Per alias: a FIFO semaphore with `queue.depth` permits (**default 4**) — `tokio::sync::Semaphore` is fair and
  cancel-safe, and a request's permit is released when its response stream ends (the `LogGuard`/`InFlight` drop already
  brackets exactly that, `crates/plinth-engines/src/metrics/mod.rs:427` `begin_request`).
* The queue is per instance: a busy `default` never delays a request for `coder`.
* The gateway does **not** guess the engine's slot count. One in-flight request per instance is the conservative
  assumption; a launch whose options say otherwise (an engine that serves N slots) may raise it per instance
  (`queue.parallel`, future field, not in schema 1) — today no launch option exposes slots, so 0.1.9 ships 1.

### 5.2 Timeout and refusal

* Wait bound: `queue.wait_secs` (**default 30**).
* On expiry: `503` with `instance_busy`, a readable sentence, and `Retry-After: 5` — the same number and the same
  mechanism the auto-load refusals already use (`RETRY_AFTER_SECS`, `autoload.rs:74`; `retry_after`, `manage.rs:66`;
  the header is written by `retry_after(&mut r, …)`, `gateway/mod.rs:1041`).
* While `starting`: the same queue, and on expiry `instance_starting` with `Retry-After: 5`.
* While `failed`: no queue at all — `instance_failed` immediately, with the engine's last line.
* A request that was admitted runs to completion. Nothing evicts it, nothing cancels it to make room, no queue entry
  ever interrupts a generation. That is today's rule for model switching (`Code::SwitchBusy`: "switching never
  interrupts a request", `autoload.rs:37-42`) raised to a gateway invariant.

### 5.3 Auto-load stays, per instance

With two instances the existing request-driven start keeps its meaning **inside** one alias:

* the alias is `stopped`, its `auto_load` is `allow`, the request is one of the four inference POSTs → start it, the
  request joins the single flight (today's `Flight`/`LoadState`, `autoload.rs:187-360`), and its answer is the
  504-or-forward of §4.4;
* the same alias is already `starting` for another request → join that flight (today's behaviour);
* another alias is `starting` → **nothing happens to it**; this request's alias is served on its own;
* `switch_on_request` (`autoload.rs:90-94`, defaulted **on** at `autoload.rs:110`) may no longer stop a running model to load another one.
  In 0.1.9 that switch is dead for cross-instance decisions: two instances is the answer to "I need another model",
  and an automatic eviction is forbidden (§9). Whether the flag survives in any form is question 4 of §11.

---

## 6. Migration from 0.1.x

### 6.1 Inputs (read, never written)

| Source | What it tells us |
| --- | --- |
| `%APPDATA%\Plinth\settings.json` (`PLINTH_DATA_DIR` overrides, `settings.rs:105-115`) | `active_library` (`settings.rs:252-262`) and `gateway_port`. |
| `%APPDATA%\Plinth\desktop-ui.json` | `current_model: {repo, revision, file?}` — the model the app had selected (`settings.rs:131-133`; read at startup by `crates/plinth-desktop/src/real/lifecycle.rs:78`). |
| `<library>/models/<owner>/<repo>/<rev>/plinth.model.json` | The model's saved `auto_load`, `profiles`, `default_profile` — alias, preset, context, GPU layers, MoE layers, devices, tuning, `extra_args` (`modelmeta.rs:1-30`, `modelmeta.rs:78-121`). |
| `<library>/autoload.json` | `timeout_secs`, `idle_unload_minutes`, `allow_remote`, `switch_on_request` (`autoload.rs:68-94`, defaults at `autoload.rs:110`). |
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
  `Endpoint.alias`** (`llama_cpp/mod.rs:433`), so no existing client has to change its `model` field;
* `auto_load` from the model's `plinth.model.json` (default `deny`);
* `keep_warm.mode` = `manual` and `keep_warm.idle_unload_minutes` = the old `autoload.json` value, so an install that
  had idle unload on keeps it on for `default`;
* `restart.mode` = `no`, `queue` defaults.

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
  that cannot prove it is Plinth (`instance.rs`, `PeerError::Unverified`); the migration adds nothing there.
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
plinth instance create <alias> --model <library-id> [--engine …] [--preset …] [--context N] [--devices auto|cpu|N[,N]]
                                [--extra-arg ARG]… [--autoload allow|deny] [--model-alias NAME] [--keep-warm]
plinth instance remove <alias> [--yes]
plinth instance start  <alias> [--wait-secs N]
plinth instance stop   <alias> [--wait-secs N]
plinth instance restart <alias> [--wait-secs N]
plinth instance logs   <alias> [--lines N]
plinth instance migrate [--no-hash]
```

Design points:

* **Definition commands and lifecycle commands are different animals.** `list|show|create|remove|migrate` read and
  write files under `<library>/instances` (they take `--library`, `PLINTH_LIBRARY`, else the app's library — the
  `LibraryArgs` convention, `crates/plinth-cli/src/engines.rs:32-34`). `start|stop|restart` **ask the gateway**
  (`/plinth/v1/instances…`, signed with `instance::send_signed`), because the gateway process owns the processes
  (§2.3). `list` merges both: the files, plus what the gateway reports, or `state: "stopped"` when nothing answers.
  `logs` reads the record's `last_run.run_dir` from disk and only asks the gateway which run is current.
* **`create` never starts anything.** It validates (alias syntax, conflict, model resolvable, engine build present) and
  writes the file. Starting is a separate, explicit command — the same split as `models load` vs `models fit`.
* **`--json` for every command.** One object on stdout with `"schema": 1` through `out::with_schema`
  (`crates/plinth-cli/src/out.rs:65`), errors as `{"schema":1,"error":{"code","params","message"}}` on stderr
  (`out.rs`), and a command that waits prints `{"event":"progress"|"note"}` lines. Same contract as every other command
  (`docs/cli-for-agents.md`).
* **Shapes** (stable, tested by `crates/plinth-cli/tests/`):

```json
{"schema":1,"library_used":{"path":"…","source":"flag"},
 "instances":[{"alias":"default","model_alias":"Qwen3-0.6B-Q8_0","state":"running","port":51423,"pid":4812,
               "engine":"llama_cpp","build":"b12971-cuda12","model":"Qwen/…/Qwen3-0.6B-Q8_0.gguf",
               "model_sha256":"9f2c…","since":"2026-12-11T06:12:05.002Z","queue":{"in_flight":0,"queued":0},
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
| the start failed: the engine refused, crashed, or the gateway could not be asked | 1 (`ERROR`) |
| Plinth refused before starting anything: unreadable definition, digest mismatch, missing build, alias conflict | 2 (`CHECK_FAILED`) |
| no such alias, no instance file, nothing answers at the gateway | 3 (`MISSING`) |
| the alias is running/starting and the operation needs it stopped (a `create` over a running alias) | 4 (`BUSY`) |
| Ctrl+C while waiting for `running` | 5 (`CANCELLED`) |
| bad flag or value | 64 (`USAGE`) |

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

1. **No admission refusal on estimated VRAM or RAM. Over-subscription is a warning; starting is allowed.**
   The estimate may annotate, predict and warn; it may not return "no" for an instance start that a person, a CLI or an
   API call asked for. Starting two instances that together exceed the cards is a legitimate, visible choice.
2. **No automatic eviction.** Plinth never stops an instance to make room for another one, never unloads one because a
   request named a different model, and never unloads one because the estimate says the second one will not fit. The
   only stops are: a person, an explicit API/CLI call, the configured `keep_warm.mode = auto_unload` on **that same**
   instance (off by default), and Plinth exiting.
3. **No automatic downgrade.** A start, a retry or a restart never silently changes what was asked for: no smaller
   context, no fewer GPU layers, no CPU plan, no different build, no different quantisation, no dropped extra argument.
   If the launch as configured cannot run, the answer is the engine's own failure, not a quietly different launch.
4. **No background conversion, deletion or move.** Nothing converts a model, deletes a derived folder, moves a file or
   garbage-collects a blob while nobody is watching. A conversion happens only inside an explicit prepare/start the
   person asked for, with the approved write cap (`PrepPlan::write_cap`), and stays visible; `cas gc --delete` and
   `library remove` stay explicit commands with their own flags (`crates/plinth-cli/src/main.rs`).
5. **Only structural blocks may refuse a start.** Exhaustive list: the model file is missing; its content is not the
   recorded hash; the format is not one the chosen engine reads (a `.basalt` pack given to llama.cpp); no installed
   build matches the engine and the hardware; the definition file cannot be read (§1.5); the alias is taken; the
   previous cleanup is stuck (the model's files are still locked by processes Plinth cannot kill — a structural fact,
   not a memory judgement); an engine that would have to convert files first *and* a conversion is not part of this
   call.
6. **OOM and engine errors are shown verbatim.** Plinth does not read the engine's log and translate it into a verdict
   ("out of memory", "VRAM too small", "bad model"). It shows the engine's own line, its exit code and the run folder
   where the whole log is. `Error::StartFailed { reason, log_tail, run_dir }` and `Ended::Crashed { detail, run_dir }`
   (`host.rs:187-199`) are the shape; `fit.rs`'s codes are estimates for *warnings*, never a substitute for what the
   engine said.

### 9.1 Where today's code disagrees with these invariants

Stated plainly so the lead can decide, not silently "fixed" by this document:

| Invariant | Current code | Recommendation |
| --- | --- | --- |
| 1 — no admission refusal | `fit::check_auto` (`crates/plinth-engines/src/fit.rs:143`) refuses an **auto-load** start when the private memory does not fit (`not_enough_ram`), and `autoload.rs:437-447` turns that into a 503 before anything starts. `fit::check` (a person's start) already only warns (`fit.rs:19-21`, and the test case at `fit.rs:1282`: "a person's start of the same model is warned, not refused"). | Keep the refusal **only** for the request-driven auto-load path and say so in the invariant's wording ("a start nobody asked for may be refused when the *private* memory does not fit; a start somebody asked for may not"). A CLI/API start of a second instance must never hit it. |
| 2 — no automatic eviction | `switch_on_request` (`autoload.rs:90-94`, default **on** at `autoload.rs:110`) stops the running model to load the one a request named. `idle_check` (`autoload.rs`, the idle timer) stops an auto-loaded model after `idle_unload_minutes`. | Cross-instance switching is dead in 0.1.9 (two instances replace it). Idle unload survives only as `keep_warm.mode = auto_unload` on the instance itself, default off (it already defaults to 0 = off, `autoload.rs:110`). |
| 3 — no automatic downgrade | `EngineAdapter::retry_launch` (`adapter.rs:241`) starts a second launch with changed parameters after a failure; today only Basalt implements it, dropping a RAM budget (`basalt/mod.rs:1875-1890`), and it is reported as a note. The auto-load path also forces the CPU plan when the estimate settles there (`cpu_fallback` → `force_cpu`, `autoload.rs:450-455`). | Keep `retry_launch` only inside a start somebody asked for, always reported; never on a crash restart and never in a background path. Drop `cpu_fallback`-induced changes from any 0.1.9 path that is not the (already estimated) auto-load. |
| 4 — no background conversion | A start may convert (`host.rs::plan_and_prepare` → `adapter.prepare`), which is foreground and approved; an **update restart** explicitly refuses to convert (`Conversions::SmallRebuildOnly`, `host.rs:859` and the update restart at `host.rs:939`/`host.rs:954`). | Already consistent; the 0.1.9 restart policy must keep the `SmallRebuildOnly` rule — a crash restart is not an occasion to convert. |
| 6 — verbatim errors | Mostly consistent (`log_tail`, `Ended::Crashed.detail`, `enrich_start_failure`). But the estimate's `not_enough_ram` sentence *is* a Plinth verdict, and `fit.rs`'s code names are turned into user-facing sentences in the UI. | Keep them as warnings; never let an estimate sentence replace an engine's line in `last_exit.line`. |

The `needs_preparation` refusal (`fit.rs:143` `check_auto` → `autoload.rs:437-447`, `Code::NeedsPreparation => 409` at `autoload.rs:440`) needs a decision too: it is structural in the sense
that Plinth will not convert in the background, but the invariant's list (§9, invariant 5) must name it explicitly, otherwise the
code and the document disagree on day one (§11, question 5).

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
| 2 | **Launch with the port as an argument** | `launch(prepared, preset, hw, port) -> LaunchSpec` — the port is a **parameter**, not a field of the prepared value | An instance is `(build, model, params, port)`. Today the port is baked into `Prepared` at prepare time (`types.rs:927-940`, chosen at `llama_cpp/mod.rs:254`, stored into the endpoint at `llama_cpp/mod.rs:465`), so one prepared plan cannot be launched twice and a port retry forces a re-prepare | `Prepared.port` + `EngineAdapter::launch_spec` |
| 3 | **Health / readiness** | `health(spec) -> Ready \| Loading \| Refused(engine text)` with the health path and a timeout, plus the "answered /health but refuses the first request" case | Two instances become ready independently; the queue of §4.4 is keyed on exactly this answer; the readiness timeout stays `DEFAULT_READY_TIMEOUT` 1800 s (`supervisor.rs:123`) | `Endpoint.health_path` + the 250 ms poll in `Supervisor::start` + `EngineAdapter::warm_up` (`adapter.rs:249-259`) |
| 4 | **Stop** | `stop(spec) -> Option<StopPlan { request, deadline }>`: optionally a graceful request (a route or a control command) and how long to wait before the kill. `None` means "kill the process tree", which is what happens today | Plinth must be able to stop one instance without touching the other, and must say in the log which of the two ways it used | none: `child.start_kill()` + `JobObject::terminate` (`supervisor.rs`, `watch`; `job.rs:404`) |
| 5 | **Device set** | `device_set(prepared, hw) -> { requested, effective: Vec<index> \| Unknown, why }`, read-only variant included | Diagnostics and warnings **only** (§9, invariant 1). The instance file records `devices`; the effective set is what a UI shows and what a warning names. Never a gate | `EngineAdapter::gpu_plan` → `gpuplan::GpuPlan` (`adapter.rs:144`) |
| 6 | **Capabilities** | `capabilities(build) -> { side_inputs, extra_args: Accepted\|Refused, model_formats, can_run_on(hw) }`, with `Unknown` never refusing | §9's structural list (invariant 5) needs two answers the contract alone can give: does this build read this format, and can it run on this hardware. Everything else (features, inference quality) is a warning | `crates/plinth-engines/src/caps` (`Cap`, `plinth-caps.json`, `Evidence`), `adapter.rs::side_inputs`, `types::extra_args` |
| 7 | **Manifest** | The engine manifest must carry: engine id, version, backend, build dir, executable, health path, whether it takes extra arguments, and its toolchain/arch — the same fields the instance file and a build listing need | `plinth instance create` validates an engine before writing a definition; a missing/incompatible build is a structural block, resolved without starting the engine | `engine.json` + `plinth-build-manifest.json` (`build_manifest.rs`), `BuildRef` |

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

Each with a recommendation; none blocks writing the code for the parts that do not depend on it.

1. **Instance files per library (`<library>/instances/<alias>.json`) or one file in the data folder?**
   *Recommendation: per library.* Instances reference library-relative build folders and model ids, so a definition
   must travel with the library (`plinth library move` exists, `plinth-runtime/src/library/migrate.rs`). A global file
   would break on the second library root (`Settings::library_roots`).

2. **`schema_version: 1` (this document, per the task) or the repo's existing `"schema": 1`?**
   Every versioned file in the repo today uses `"schema"` (`modelmeta.rs:46`, `autoload.rs:69`, `settings.rs`
   `SETTINGS_SCHEMA`). *Recommendation: use `"schema": 1` for consistency*, and if `schema_version` is preferred,
   change the name in `modelmeta.json`/`autoload.json` in the same release rather than having two conventions forever.

3. **Is `model_alias` (a second name) worth it, or should an instance have exactly one name?**
   *Recommendation: keep both.* Without `model_alias`, `plinth run --alias X` either renames the instance (breaking
   "0.1.7 clients keep working") or drops the flag. With it, `alias` is the file/routing/UI name and `model_alias` is
   the compatibility name.

4. **Does `switch_on_request` survive at all in 0.1.9?** It stops one model to load another on request, which §9's invariant 2
   forbids across instances. *Recommendation: remove the cross-model behaviour and keep the flag only as "a request may
   start its own instance when that instance's `auto_load` is allow"*. Keeping a flag that can silently stop an
   instance contradicts the guardrail.

5. **Does the auto-load path keep refusing on `not_enough_ram` (§9.1)?** *Recommendation: yes, and only there*, with
   the invariant's wording narrowed accordingly: a start nobody asked for may be refused when the **private** memory
   (KV cache + compute buffers + process) does not fit; a start somebody asked for never is. Also add
   `needs_preparation` to the structural list explicitly.

6. **`retry_launch` on a crash restart: allowed or not?** *Recommendation: not.* A restart repeats the launch that was
   approved; a failure keeps the instance `failed` with the engine's line. A person may then start it differently.

7. **Port allocation: keep `free_port()` + a bind-failure heuristic, or something stronger?** *Recommendation: keep it
   for 0.1.9* (it is what every adapter does today, and the engines are separate processes that bind their own port).
   Revisit only if the Engine Contract can take a pre-bound socket and every engine accepts one — which is not the case
   for the Python-based control server.

8. **One gateway-wide access log, or one per instance?** *Recommendation: one gateway-wide
   `<library>/logs/gateway-access.jsonl`* with an `alias` field per line. Per-instance run folders keep the engine's
   own `stdout`/`stderr`; the gateway's request log is about the gateway, and splitting it would make "who called
   what" unanswerable in one file.

9. **Should `create` allow a pinned port (`--port`)?** *Recommendation: no in 0.1.9.* A pinned port becomes a
   structural start failure whenever anything else takes it, and the `/i/<alias>/` route means nobody needs a stable
   engine port. Keep `port` a diagnostic field.

10. **Two Plinth processes over one library: refuse the second, or allow it?** *Recommendation: refuse the second
    gateway* (it already cannot bind 17870, and `plinth instance start` asks the running one). The instance files get
    the write lock (§1.4) regardless, so a second process cannot corrupt them — but it must not start a second engine
    for an alias that the first one is running.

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
in §0, the supervisor's states and cleanup protocol, `free_port`, the gateway's routing/streaming/error paths and its
management routes, `autoload`'s refusals and retry hint, `fit`'s warn-vs-refuse split, the per-model and per-library
settings formats and their atomic-write patterns, the CAS layout and its `has_blob`/`blob_path` API, the digest record,
the Job Object's kill-on-close, the CLI's exit-code table and JSON conventions, and the i18n catalog test that constrains
new message codes.

**Not verified (no engine was started; this task is documentation only):**

* that two instances of the same model file really share the model's `FileLock`s without one of them being refused —
  the shared-lock path (`LockKind::Start` → `try_lock_shared`) is read, not exercised;
* the actual behaviour of two engines on one GPU beyond what the estimate predicts (that is the point of §9, invariant 1, but the
  numbers were not measured here);
* whether every engine's own port handling tolerates a port that was taken between `free_port()` and its bind — the
  bind-failure heuristic of §3 is a design, not a measurement;
* the desktop app's exact call sequence for `current_model` beyond the read at
  `crates/plinth-desktop/src/real/lifecycle.rs:78` — the migration reads the same key, but the app's own load path was
  not traced end to end;
* the Engine Contract's current draft: the `pec-v1` worktree is at `0e0d557` with no commits of its own, so §10 is a
  proposal to align against, not a description of existing code.
