//! `plinth instance …` (`docs/instances-v1.md` section 7): list, show, create, remove, start, stop,
//! restart, logs and migrate the instance definitions of a library (`<library>/instances/*.json`).
//!
//! ## Two kinds of command, and who writes
//!
//! * `list` and `show` only read. `list` merges the files with what the gateway reports, so a row
//!   is live when a gateway serves this PC and `state: "stopped"` when nothing answers.
//! * `create`, `remove` and `migrate` change the definitions. While a gateway runs, they are
//!   **commands to it** (`POST`/`DELETE /plinth/v1/instances`, `POST /plinth/v1/instances/migrate`)
//!   and they return only after it acknowledges that the routing map has been rebuilt (section
//!   4.1). Only when no gateway answers does the command line write the file itself, and then it
//!   says plainly that nothing routes until the next gateway start (section 8: one writer).
//! * `start`, `stop` and `restart` always ask the gateway, because the gateway process owns the
//!   instance processes (section 2.3). With no gateway they say that nothing is running and exit
//!   `MISSING` (3); they never start an engine by themselves.
//! * `logs` asks the gateway which run is current; with no gateway it reads the last run's folder
//!   from the record, which is exactly what section 7 asks it to do.
//!
//! Every request is signed with this Windows user's local management token (`instance::send_signed`),
//! the same proof `/plinth/v1/models/load` needs, and the token is never sent or printed.
//!
//! ## Exit codes (section 7)
//!
//! `0` done (including "already running"), `1` the start failed / the command failed, `2` a check
//! refused before anything started (`instance_invalid`, `instance_alias_conflict`,
//! `instance_unreadable`, a missing engine build), `3` no such alias or nothing answers at the
//! gateway, `4` the alias is running/starting and the operation needs it stopped, `5` Ctrl+C while
//! waiting, `64` a bad flag or value. The numbers come from `out.rs`; nothing here invents one.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use clap::{Args, Subcommand};
use plinth_core::msg::{Code, Coded};
use plinth_engines::instances::gateway_lock::{self, GatewayHolder, Probe};
use plinth_engines::instances::{
    choose_installed_build, migrate_default, validate_alias, AutoLoad, EngineRef, Instance, InstanceStore, KeepWarm, LaunchParams, ModelRef, MigrationOutcome,
};
use plinth_engines::library::Library;
use plinth_engines::manage::{self, ManageError};
use plinth_engines::{engine_build, model_digest, supervisor, EngineId};
use plinth_runtime::local_peer::PeerError;
use serde_json::{json, Value};

use crate::instance::{client, local_base, peer_error, read, send_signed};
use crate::out::{self, exit};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// The commands of `plinth instance`.
#[derive(Subcommand)]
pub enum InstanceCommand {
    /// Every instance of the library: the definitions on disk plus, when a gateway answers, its live state.
    #[command(after_long_help = "Example:\n  plinth instance list --json\nWithout a running gateway every row is `\"state\":\"stopped\"`, because only the gateway knows what runs.")]
    List {
        #[command(flatten)]
        lib: LibArgs,
    },
    /// One instance: its definition, and its live state when a gateway answers.
    Show {
        /// The instance's alias (`coder`, `default`, …).
        alias: String,
        #[command(flatten)]
        lib: LibArgs,
    },
    /// Show which installed build an instance runs, or choose another one (issue #313).
    #[command(after_long_help = "Examples:\n  plinth instance engine default --json\n  plinth instance engine default --build b12971-cuda12 --json\n  plinth instance engine default --follow-active --json\n\
Without --build or --follow-active this only reports: what the file pins, what a start would use now, what the engine's\n\
active.json names, and which builds are installed. --build takes a build already in the library (its folder or version);\n\
--follow-active makes future engine updates switch this instance too. A pinned build is never replaced silently: a start is\n\
refused when the pinned build is gone. A running instance must be stopped first.")]
    Engine {
        /// The instance's alias.
        alias: String,
        /// An installed build to pin: its folder (`b12971-cuda12`), its version, or `engines/<engine>/<folder>`.
        #[arg(long, conflicts_with = "follow_active")]
        build: Option<String>,
        /// Follow the engine's active build (`engines/<engine>/active.json`) instead of pinning one.
        #[arg(long = "follow-active")]
        follow_active: bool,
        #[command(flatten)]
        lib: LibArgs,
    },
    /// Write a definition. Never starts anything; `plinth instance start <alias>` is the separate step.
    #[command(after_long_help = "Example:\n  plinth instance create coder --model Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf --library . --json\n\
The engine build comes from --build, else the engine's active build (default llama.cpp), and must be installed in the library, because a record that names no build could never start.\n\
--follow-active records that the instance follows active.json instead of pinning a build.
With a gateway running the command is sent to it and returns once the routing map names the new alias; without one it writes\n\
`<library>/instances/<alias>.json` and says that the next gateway start loads it.")]
    Create(CreateArgs),
    /// Remove a stopped definition. A running one is refused (`instance_running`): stop it first.
    Remove {
        /// The instance's alias.
        alias: String,
        /// Accepted for scripts; remove never asks (it refuses a running instance instead of stopping it).
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        lib: LibArgs,
    },
    /// Start an instance through the gateway that runs this PC's instances.
    Start {
        /// The instance's alias.
        alias: String,
        /// Seconds to wait for the start to be acknowledged (the gateway's own publish gate decides when it is ready).
        #[arg(long, default_value_t = 180)]
        wait_secs: u64,
        #[command(flatten)]
        lib: LibArgs,
    },
    /// Stop an instance and wait until its processes and model locks are gone.
    Stop {
        /// The instance's alias.
        alias: String,
        /// Seconds to wait for the stop to be acknowledged.
        #[arg(long, default_value_t = 60)]
        wait_secs: u64,
        #[command(flatten)]
        lib: LibArgs,
    },
    /// Stop an instance and start it again, reported as the two operations it is.
    Restart {
        /// The instance's alias.
        alias: String,
        /// Seconds to wait for the restart to be acknowledged.
        #[arg(long, default_value_t = 180)]
        wait_secs: u64,
        #[command(flatten)]
        lib: LibArgs,
    },
    /// The last lines of an instance's log and the run folder they came from.
    Logs {
        /// The instance's alias.
        alias: String,
        /// How many lines of each log file to print.
        #[arg(long, default_value_t = 80)]
        lines: usize,
        #[command(flatten)]
        lib: LibArgs,
    },
    /// The manual form of the 0.1.x migration: write `instances/default.json` once, after a backup.
    #[command(after_long_help = "Example:\n  plinth instance migrate --library . --json\n\
Idempotent: when `instances/default.json` exists nothing is written. `--no-hash` leaves the model's SHA-256\n\
out of the record (a 30 GB hash takes minutes); the first start fills it in.")]
    Migrate {
        /// Do not hash the model file now: the record is written without a SHA-256 and the first start fills it in.
        #[arg(long)]
        no_hash: bool,
        #[command(flatten)]
        lib: LibArgs,
    },
}

/// `--library` on every one of these commands: the flag, else `PLINTH_LIBRARY`, else the library the
/// Plinth app uses (`crate::defaults::library`, the same resolution as `LibraryArgs`).
#[derive(Args, Clone)]
pub struct LibArgs {
    /// Library root (`<library>/instances` holds the definitions). Also read from PLINTH_LIBRARY; default: the library the Plinth app uses.
    #[arg(long, env = "PLINTH_LIBRARY")]
    library: Option<PathBuf>,
}

impl LibArgs {
    fn open(&self) -> Res<Library> {
        Ok(Library::new(crate::defaults::library(&self.library)?))
    }
}

/// The flags of `create` (section 7). Either `--model` (a model the library holds) or `--definition`
/// (a whole schema 1 record, the body `POST /plinth/v1/instances` takes) builds the record.
#[derive(Args)]
pub struct CreateArgs {
    /// The instance's alias: 1 to 32 characters, a lowercase letter or digit first, then lowercase letters, digits, '-' or '_'.
    alias: String,
    /// The model to run, as `plinth models list` names it (`owner/repo/revision/file.gguf`).
    #[arg(long)]
    model: Option<String>,
    /// A whole instance definition (a schema 1 record) to create instead of `--model`.
    #[arg(long)]
    definition: Option<PathBuf>,
    /// The engine to run it on: llama_cpp (default), strata, polystrata or basalt. A build of it must be installed in the library.
    #[arg(long)]
    engine: Option<String>,
    /// Pin an installed build of the engine: its folder (`b12971-cuda12`, `0.1.66-cuda13`), its version, or
    /// `engines/<engine>/<folder>`. Omitted: the active build is pinned (see `plinth engine list`). Nothing is installed here.
    #[arg(long)]
    build: Option<String>,
    /// Follow the engine's active build (`engines/<engine>/active.json`) instead of pinning one: an engine update
    /// then switches this instance too, without rewriting the file.
    #[arg(long = "follow-active", conflicts_with = "build")]
    follow_active: bool,
    /// balanced (default), long_context or low_vram.
    #[arg(long)]
    preset: Option<String>,
    /// Context size in tokens. Default: the engine's own.
    #[arg(long)]
    context: Option<u32>,
    /// auto (default), cpu, or card numbers like 0 or 0,1.
    #[arg(long)]
    devices: Option<String>,
    /// One extra engine argument (repeatable).
    #[arg(long = "extra-arg")]
    extra_arg: Vec<String>,
    /// CPU threads (llama.cpp `-t`, PolyStrata `--threads`). Omitted is every physical core.
    #[arg(long)]
    threads: Option<u32>,
    /// Conversation-memory type: f16, q8_0, q4_0, or nvfp4 (PolyStrata only: its `--kv nvfp4`); llama.cpp b12971 also takes f32,
    /// bf16, f8_e4m3, q4_1, iq4_nl, q5_0 and q5_1. Omitted is Plinth's own
    /// choice for the engine.
    #[arg(long, value_name = "TYPE")]
    cache_type: Option<String>,
    /// Speculative decoding on PolyStrata: auto, mtp or off. Omitted is auto: the engine's own behaviour.
    #[arg(long, value_name = "off|auto|mtp")]
    drafting: Option<String>,
    /// MiB of video memory Strata and PolyStrata leave free (`--vram-reserve-mib`). Omitted is Plinth's own default.
    #[arg(long, value_name = "MiB")]
    vram_reserve_mib: Option<u32>,
    /// Conversation cache of the Strata engines (`--conversation-cache-mib`): a number of MiB, `0` to keep it off, or `auto`
    /// for the engine to size it from the RAM free once the model is loaded. Omitted writes no flag, so the engine keeps its
    /// own default — the cache off on the PolyStrata builds checked so far (issue #288).
    #[arg(long, value_name = "auto|0|MiB")]
    conversation_cache_mib: Option<String>,
    /// Whether a request that names this instance may start it: deny (default) or allow.
    #[arg(long)]
    autoload: Option<String>,
    /// The second id requests may name for this instance (its model alias). Default: none.
    #[arg(long = "model-alias")]
    model_alias: Option<String>,
    /// Keep it warm: start it when the gateway starts and after a crash (the record's `keep_warm` mode).
    #[arg(long = "keep-warm")]
    keep_warm: bool,
    #[command(flatten)]
    lib: LibArgs,
}

pub fn run(cmd: InstanceCommand) -> Res<u8> {
    match cmd {
        InstanceCommand::List { lib } => list(lib),
        InstanceCommand::Show { alias, lib } => show(&alias, lib),
        InstanceCommand::Engine { alias, build, follow_active, lib } => engine(&alias, build, follow_active, lib),
        InstanceCommand::Create(a) => create(a),
        InstanceCommand::Remove { alias, yes: _yes, lib } => remove(&alias, lib),
        InstanceCommand::Start { alias, wait_secs, lib } => drive(Driven::Start, &alias, wait_secs, lib),
        InstanceCommand::Stop { alias, wait_secs, lib } => drive(Driven::Stop, &alias, wait_secs, lib),
        InstanceCommand::Restart { alias, wait_secs, lib } => drive(Driven::Restart, &alias, wait_secs, lib),
        InstanceCommand::Logs { alias, lines, lib } => logs(&alias, lines, lib),
        InstanceCommand::Migrate { no_hash, lib } => migrate(no_hash, lib),
    }
}

// ------------------------------------------------------------------------------------------------ shared

fn runtime() -> Res<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread().enable_all().build()?)
}

/// `http://127.0.0.1:<port>`: the address `plinth status` and `plinth stop` use, from the same shared settings
/// (the app's saved `gateway_port`, 17870 unless changed there). It is *one* of the two proofs of section 8 —
/// the other is the library's own lock, see [`gateway_of`].
fn gateway_base() -> Res<String> {
    local_base(&plinth_runtime::settings::default_gateway_url())
}

/// A connection that never got an answer: nothing is listening, or it does not answer in time.
fn down(e: &reqwest::Error) -> bool {
    e.is_connect() || e.is_timeout()
}

/// A refusal of the management code, keeping its own message code (so `--json` and the exit code can
/// tell `instance_unknown` from `instance_running`).
fn manage_err(e: ManageError) -> Box<dyn std::error::Error> {
    Box::new(out::CliError::new(e.coded(), format!("{} ({})", e.message, e.code)))
}

/// A message code with the exit code of its category, for what this module refuses before any request.
fn refusal(coded: Coded, message: impl Into<String>, exit_code: u8) -> Box<dyn std::error::Error> {
    Box::new(out::CliError::new(coded, message).with_exit(exit_code))
}

/// Waits a wait: the request and Ctrl+C, so a cancelled wait is exit `CANCELLED` and never a failure.
async fn race_cancel<F, T>(fut: F) -> Res<Option<T>>
where
    F: std::future::Future<Output = T>,
{
    tokio::select! {
        v = fut => Ok(Some(v)),
        _ = crate::engines::stop_signal() => Ok(None),
    }
}

/// Nothing answers at `base`.
fn nothing_running(base: &str) -> Box<dyn std::error::Error> {
    let message = format!(
        "nothing is running: no gateway answers at {base}, and the gateway process owns the instances. \
         Start one with `plinth serve --instances --library <dir>` (or `plinth run`), then ask again."
    );
    refusal(Coded::new(Code::GatewayUnreachable).with("detail", message.clone()), message, exit::MISSING)
}

/// A gateway runs, but without the instance registry: it serves the 0.1.7 single-model flow.
fn no_registry(base: &str) -> Box<dyn std::error::Error> {
    let message = format!(
        "the gateway at {base} serves no instance definitions: start it with `plinth serve --instances` \
         (its own start or stop would otherwise leave the definitions unread). Nothing was written behind its back."
    );
    refusal(Coded::new(Code::NotImplementedHere).with("what", "instance definitions"), message, exit::ERROR)
}

/// What answers on the address that was asked.
enum Answer {
    /// The gateway serves the registry; the value is its `instances` array.
    Registry(Value),
    /// A gateway answers, but this one has no instance registry.
    NoRegistry,
    /// Nothing answers at that address.
    Nothing,
}

/// The library's gateway, as the two proofs of section 8 find it: the library's own `.gateway.lock` (which says
/// *this* library has a gateway, whatever port it listens on) and the configured port (which says something
/// answers). They are kept apart on purpose: a gateway answering on the port for another library is not this
/// library's gateway, and the lock is what decides.
struct Found {
    /// The address that was asked: the holder's own port when the lock is held, else the configured one.
    base: String,
    /// The lock's holder when the lock is held — this library has a gateway. `None` when no process is one.
    holder: Option<GatewayHolder>,
    /// Which proof said "a gateway runs", for the person and for `--json`: `lock` (the library's lock is
    /// held), `port` (only the port answered: a gateway that does not serve this library), `none`.
    told_by: &'static str,
    /// What the address answered.
    answer: Answer,
}

impl Found {
    /// The live rows, only when this library's own gateway serves them.
    fn rows(&self) -> Option<&Value> {
        match (&self.answer, self.holder.is_some()) {
            (Answer::Registry(v), true) => Some(v),
            _ => None,
        }
    }

    /// A process holds this library's lock but answers no instance registry: a mode this build does not
    /// start, and one the command line never writes behind.
    fn locked_without_registry(&self) -> bool {
        self.holder.is_some() && matches!(self.answer, Answer::NoRegistry)
    }

    /// The same answer for `--json`, including which proof said it.
    fn describe(&self) -> Value {
        json!({
            "running": self.holder.is_some(),
            "told_by": self.told_by,
            "pid": self.holder.as_ref().map(|h| json!(h.pid)).unwrap_or(Value::Null),
            "port": self.holder.as_ref().and_then(|h| h.gateway_port).map(|p| json!(p)).unwrap_or(Value::Null),
            "url": self.base,
            "port_answers": !matches!(self.answer, Answer::Nothing),
        })
    }
}

/// What a gateway says about itself (see [`self_report`]).
struct SelfReport {
    /// The library its program settings name, when it has one.
    library: Option<String>,
    /// Whether it serves an instance registry (`/plinth/v1/instances`).
    instances: bool,
}

/// Is a gateway running for *this library*? Section 8: the lock first, the port second, and the answer says
/// which one told it. A lock held by a process whose port does not answer is a refusal, not an invitation to
/// write behind its back; a port that answers while the lock is free belongs to a gateway that serves another
/// library, and this library's definitions are then the command line's to write.
async fn gateway_of(c: &reqwest::Client, lib: &Library) -> Res<Found> {
    let configured = gateway_base()?;
    let lock_path = gateway_lock::path(lib);
    let holder = match gateway_lock::probe(lib) {
        Ok(Probe::Held(h)) => h,
        Ok(Probe::Free) => None,
        Err(e) => {
            let message = format!("cannot read {} to see whether a gateway serves this library: {e}", lock_path.display());
            return Err(refusal(Coded::new(Code::GatewayUnreachable).with("detail", message.clone()), message, exit::ERROR));
        }
    };
    // the holder's own port, when it wrote one: that is where the running gateway answers, however this process
    // was configured (`settings.json`` gateway_port` says something answers, not what serves this library)
    let base = match holder.as_ref().and_then(|h| h.gateway_port) {
        Some(port) => gateway_lock::url_of(port),
        None => configured.clone(),
    };
    let answer = match read(c, &base, "/plinth/v1/instances").await {
        Ok(r) => {
            let code = r.status();
            let body: Value = r.json().await.unwrap_or(Value::Null);
            if code.is_success() {
                Answer::Registry(body["instances"].clone())
            } else if code.as_u16() == 404 {
                Answer::NoRegistry
            } else {
                return Err(out::api_error(code.as_u16(), &body, "the gateway refused the instance listing"));
            }
        }
        Err(PeerError::Transport(e)) if down(&e) => Answer::Nothing,
        Err(e) => return Err(peer_error(e)),
    };
    let told_by = if holder.is_some() {
        "lock"
    } else if matches!(answer, Answer::Registry(_) | Answer::NoRegistry) {
        "port"
    } else {
        "none"
    };
    if let Some(h) = &holder {
        if matches!(answer, Answer::Nothing) {
            let who = match h.gateway_port {
                Some(_) => format!("a Plinth process (pid {})", h.pid),
                None => "a Plinth process".to_string(),
            };
            let message = format!(
                "{who} holds {}, so it is this library's gateway, but nothing answers at {base}. Nothing was written behind its back: wait for it to finish starting, or stop it and ask again.",
                lock_path.display()
            );
            return Err(refusal(Coded::new(Code::GatewayUnreachable).with("detail", message.clone()), message, exit::ERROR));
        }
    } else if !matches!(answer, Answer::Nothing) {
        // The port answers and this library's lock is free. Which sentence is true is decided by what that gateway says
        // about **itself**, read from the same port and never guessed: one that names this very library and serves no
        // instance registry is this library's own single-model gateway (the desktop's default, and `plinth serve` without
        // `--instances`), which holds no lock by design. Anything else — another library, or an answer that could not be
        // read — stays a stranger. Nothing about the rule changes: the lock, not the port, decides.
        match self_report(c, &base).await {
            Some(r) if !r.instances && r.library.as_deref().is_some_and(|l| same_library(l, lib)) => out::note(format!(
                "no process holds {}, and the gateway that answers on {base} reports this very library in single-model mode: it serves no instance registry, so it holds no lock by design. `plinth instance start`, `stop`, `restart` and `logs` cannot drive it: use the desktop's Instances page, or run `plinth serve --instances` for the command line. Nothing about the rule changed: the lock, not the port, decides (docs/instances-v1.md section 8).",
                lock_path.display()
            )),
            _ => out::note(format!(
                "no process holds {}, so no gateway serves this library; the gateway that answers on {base} is not this library's own. The lock, not the port, decides (docs/instances-v1.md section 8).",
                lock_path.display()
            )),
        }
    }
    Ok(Found { base, holder, told_by, answer })
}

/// What the gateway that answers on `base` says about itself, when it is Plinth and says anything: the library its program
/// settings name, and whether it serves an instance registry. `None` when nothing could be read — a port is never claimed
/// on a guess, and a program that does not prove it is Plinth is not listened to.
async fn self_report(c: &reqwest::Client, base: &str) -> Option<SelfReport> {
    let r = read(c, base, "/plinth/v1/status").await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    let body: Value = r.json().await.ok()?;
    // Plinth's own marker in its status answer; anything else is not a gateway this command line can describe
    if body.get("gateway").and_then(Value::as_str) != Some("ok") {
        return None;
    }
    Some(SelfReport {
        library: body.pointer("/program/library").and_then(Value::as_str).map(str::to_string),
        instances: body.get("instances").is_some_and(|v| !v.is_null()),
    })
}

/// Whether a path a gateway reports is this library's root. Both sides are resolved to their real paths, and a path that
/// cannot be resolved proves nothing.
fn same_library(reported: &str, lib: &Library) -> bool {
    match (Path::new(reported).canonicalize(), lib.root().canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn live_of<'a>(live: &'a Value, alias: &str) -> Option<&'a Value> {
    live.as_array()?.iter().find(|r| r["alias"].as_str().is_some_and(|a| a.eq_ignore_ascii_case(alias)))
}

/// `llama_cpp` and its build, the two words the listing shows (`b12971-cuda12`), or `null` when the
/// record selects no build yet (`EngineRef::no_build_note` says what that means).
fn build_word(def: &Instance) -> Value {
    match (&def.engine.version, def.engine.backend) {
        (Some(v), Some(b)) => json!(format!("{v}-{}", b.as_str())),
        _ => Value::Null,
    }
}

/// What the file configures and what a start resolves **now**, against the builds installed
/// today: the answer `instance show`/`instance list` puts beside the row and `plinth instance
/// engine` prints. A pinned build is never substituted; when it is gone, `actual` is `null` and
/// `problem` says what to do.
fn build_view(def: &Instance, lib: &Library) -> (Value, Value, Value, bool, Option<String>) {
    let sel = def.engine_selection(lib);
    let configured = sel.configured.as_ref().map(|b| json!(b.dir_name())).unwrap_or(Value::Null);
    let actual = sel.installed.as_ref().map(|b| json!(b.build.dir_name())).unwrap_or(Value::Null);
    let active = sel.active.map(Value::String).unwrap_or(Value::Null);
    (configured, actual, active, sel.follow_active, sel.problem)
}

/// One row of `plinth instance list` (section 7's shape), from the record on disk and — when a
/// gateway answers — the runner's live state. `build` is what the file configures; `build_actual`
/// is the installed build a start would use now, and `build_active` the engine's active pointer.
fn instance_row(def: &Instance, live: Option<&Value>, lib: &Library) -> Value {
    let queue = match live {
        Some(l) => json!({
            "in_flight": l["queue"]["in_flight"],
            "queued": l["queue"]["queued"],
            "waiters": def.queue.waiters,
            "refused_total": l["queue"]["refused_total"],
            "cancelled_total": l["queue"]["cancelled_total"],
        }),
        None => json!({
            "in_flight": 0,
            "queued": 0,
            "waiters": def.queue.waiters,
            "refused_total": 0,
            "cancelled_total": 0,
        }),
    };
    // `last_exit` is the engine's own last line, verbatim, whichever side knows it (section 1.2, 2.5).
    let last_exit = match live.map(|l| &l["last_exit"]) {
        Some(v) if v.get("line").is_some_and(|x| !x.is_null()) || v.get("code").is_some_and(|x| !x.is_null()) => json!({ "line": v["line"], "code": v["code"] }),
        _ => match &def.last_exit {
            Some(x) => json!({ "line": x.line, "code": x.exit_code }),
            None => Value::Null,
        },
    };
    let since = live
        .and_then(|l| l["started_at"].as_str().map(str::to_string))
        .or_else(|| def.last_run.as_ref().and_then(|r| r.started_at.clone()));
    let run_dir = live
        .and_then(|l| l["run_dir"].as_str().map(str::to_string))
        .or_else(|| def.last_run.as_ref().map(|r| r.run_dir.clone()));
    let mut notes: Vec<String> = def.engine.no_build_note().map(str::to_string).into_iter().collect();
    let (_, build_actual, build_active, follow_active, problem) = build_view(def, lib);
    if let Some(p) = problem {
        // The selection's own sentence is more specific than the store's generic no-build note;
        // never show both for one cause.
        notes.retain(|n| !n.contains("no build is installed"));
        notes.push(p);
    }
    json!({
        "alias": def.alias,
        "model_alias": def.model_alias,
        "state": live.map(|l| l["state"].clone()).unwrap_or_else(|| json!("stopped")),
        "port": live.map(|l| l["port"].clone()).unwrap_or(Value::Null),
        "pid": live.map(|l| l["pid"].clone()).unwrap_or(Value::Null),
        "engine": def.engine.id.as_str(),
        "build": build_word(def),
        "build_actual": build_actual,
        "build_active": build_active,
        "follow_active": follow_active,
        "model": def.model.library_id,
        "model_sha256": def.model.sha256,
        "since": since,
        "run_dir": run_dir,
        "queue": queue,
        "last_exit": last_exit,
        "error": Value::Null,
        "notes": notes,
    })
}

/// A `<alias>.json` that cannot be used (section 1.5): kept where it is, reported here, never hidden
/// and never rewritten.
fn unusable_row(alias: &str, detail: &str) -> Value {
    json!({
        "alias": alias,
        "model_alias": null,
        "state": "unknown",
        "port": null,
        "pid": null,
        "engine": null,
        "build": null,
        "build_actual": null,
        "build_active": null,
        "follow_active": null,
        "model": null,
        "model_sha256": null,
        "since": null,
        "run_dir": null,
        "queue": null,
        "last_exit": null,
        "error": detail,
        "notes": [],
    })
}

/// The row plus the two fields `show`/`start`/`stop` add (section 7's second shape).
fn with_timing(mut row: Value, ready_ms: Option<u64>) -> Value {
    row["ready_ms"] = json!(ready_ms);
    row
}

/// A row of a lifecycle answer: the gateway sends the record under `definition`, and the same row
/// shape as `list` is built from it.
fn live_row(v: &Value, lib: &Library) -> Value {
    match serde_json::from_value::<Instance>(v["definition"].clone()) {
        Ok(def) => with_timing(instance_row(&def, Some(v), lib), None),
        Err(_) => {
            let mut row = unusable_row(v["alias"].as_str().unwrap_or("?"), "");
            row["error"] = Value::Null;
            row["state"] = v["state"].clone();
            row["port"] = v["port"].clone();
            row["pid"] = v["pid"].clone();
            row["run_dir"] = v["run_dir"].clone();
            with_timing(row, None)
        }
    }
}

// ------------------------------------------------------------------------------------------------ list

fn list(args: LibArgs) -> Res<u8> {
    let lib = args.open()?;
    let store = InstanceStore::new(&lib);
    let rt = runtime()?;
    rt.block_on(async move {
        let c = client(Duration::from_secs(15))?;
        // Section 8: the rows are the ones this library's own gateway serves. `gateway.describe()` says
        // whether the lock or the port found it, so a person whose port answers for another library is
        // not left guessing why every row says `stopped`.
        let found = gateway_of(&c, &lib).await?;
        let live = found.rows().cloned().unwrap_or(Value::Null);
        let listed = store.list();
        let mut rows: Vec<Value> = Vec::new();
        for def in &listed.instances {
            rows.push(instance_row(def, live_of(&live, &def.alias), &lib));
        }
        for u in &listed.unusable {
            rows.push(unusable_row(u.alias(), u.error().unwrap_or_default()));
        }
        rows.sort_by(|a, b| a["alias"].as_str().unwrap_or("").cmp(b["alias"].as_str().unwrap_or("")));
        if out::json() {
            out::print_json(json!({ "instances": rows, "gateway": found.describe() }))?;
            return Ok(exit::OK);
        }
        if rows.is_empty() {
            println!("No instances in {}. `plinth instance create <alias> --model <id>` writes one.", lib.instances_dir().display());
            return Ok(exit::OK);
        }
        for r in &rows {
            let state = r["state"].as_str().unwrap_or("?");
            let port = r["port"].as_u64().map(|p| format!(" on port {p}")).unwrap_or_default();
            println!("{state:<9} {alias:<16} {engine} {build}{port}", alias = r["alias"].as_str().unwrap_or("?"), engine = r["engine"].as_str().unwrap_or("-"), build = r["build"].as_str().unwrap_or(""));
            println!("    model: {}", r["model"].as_str().unwrap_or("-"));
            if let Some(e) = r["error"].as_str() {
                println!("    ! this file cannot be used: {e}");
            }
            for n in r["notes"].as_array().into_iter().flatten() {
                println!("    ! {}", n.as_str().unwrap_or_default());
            }
        }
        Ok(exit::OK)
    })
}

// ------------------------------------------------------------------------------------------------ show

fn show(alias: &str, args: LibArgs) -> Res<u8> {
    validate_alias(alias).map_err(|reason| out::usage(format!("the instance alias {reason}")))?;
    let lib = args.open()?;
    let def = InstanceStore::new(&lib).get(alias).map_err(manage_err)?;
    let rt = runtime()?;
    rt.block_on(async move {
        let c = client(Duration::from_secs(15))?;
        let found = gateway_of(&c, &lib).await?;
        let live = found.rows().and_then(|rows| live_of(rows, &def.alias).cloned());
        let row = with_timing(instance_row(&def, live.as_ref(), &lib), None);
        if out::json() {
            out::print_json(row)?;
            return Ok(exit::OK);
        }
        print_instance(&row);
        println!("    model alias: {}   auto-load: {:?}   keep warm: {:?}", def.model_alias.as_deref().unwrap_or("-"), def.auto_load, def.keep_warm.mode());
        Ok(exit::OK)
    })
}

fn print_instance(r: &Value) {
    let text = |k: &str| r[k].as_str().unwrap_or("-").to_string();
    let follow = r["follow_active"].as_bool().unwrap_or(false);
    let configured = r["build"].as_str();
    let actual = r["build_actual"].as_str();
    println!("instance {}: {}", text("alias"), text("state"));
    println!("    engine: {}", match (r["engine"].as_str(), configured) {
        (Some(e), _) if follow => format!("{e} (follows the active build)"),
        (Some(e), Some(b)) => format!("{e} {b}"),
        (Some(e), None) => format!("{e} (no build selected yet)"),
        _ => "-".into(),
    });
    if follow || actual != configured {
        match actual {
            Some(a) => println!("    a start uses: {a}"),
            None => println!("    a start uses: none"),
        }
    }
    if !follow {
        if let Some(a) = r["build_active"].as_str() {
            if Some(a) != configured {
                println!("    active build: {a}");
            }
        }
    }
    println!("    model: {}", text("model"));
    if let Some(p) = r["port"].as_u64() {
        println!("    port: {p}{}", r["pid"].as_u64().map(|p| format!(", pid {p}")).unwrap_or_default());
    }
    if let Some(s) = r["since"].as_str() {
        println!("    since: {s}");
    }
    if let Some(d) = r["run_dir"].as_str() {
        println!("    run folder: {d}");
    }
    if let Some(q) = r["queue"].as_object() {
        println!("    queue: {} in flight, {} queued, {} waiter(s) allowed, {} refused", q["in_flight"], q["queued"], q["waiters"], q["refused_total"]);
    }
    if let Some(l) = r["last_exit"].as_object() {
        println!("    last exit: {}{}", l["line"].as_str().unwrap_or("no line"), l["code"].as_i64().map(|c| format!(" (code {c})")).unwrap_or_default());
    }
    for n in r["notes"].as_array().into_iter().flatten() {
        println!("    ! {}", n.as_str().unwrap_or_default());
    }
}

// ------------------------------------------------------------------------------------------------ engine build choice

/// `plinth instance engine` (issue #313): report the configured and actual build, or change the
/// choice. The report is read-only; `--build` pins one installed build and `--follow-active` makes
/// the record follow `engines/<engine>/active.json` from now on. While a gateway holds the library
/// the change is sent to it (`POST /plinth/v1/instances/<alias>/engine`); with none, this process
/// writes the file (section 8: one writer) and says the next gateway start loads it.
fn engine(alias: &str, build: Option<String>, follow_active: bool, args: LibArgs) -> Res<u8> {
    validate_alias(alias).map_err(|reason| out::usage(format!("the instance alias {reason}")))?;
    let lib = args.open()?;
    let store = InstanceStore::new(&lib);
    let def = store.get(alias).map_err(manage_err)?;
    let changing = build.is_some() || follow_active;
    let wanted = if follow_active {
        Some(EngineRef::follow_active(def.engine.id))
    } else if let Some(word) = &build {
        let chosen = choose_installed_build(&lib, def.engine.id, word).map_err(|detail| {
            refusal(
                Coded::new(Code::InstanceInvalid).with("detail", detail.clone()),
                detail,
                exit::CHECK_FAILED,
            )
        })?;
        Some(EngineRef::from_build(&chosen, &lib))
    } else {
        None
    };
    let rt = runtime()?;
    rt.block_on(async move {
        let c = client(Duration::from_secs(60))?;
        let found = gateway_of(&c, &lib).await?;
        let base = found.base.clone();
        let (updated, written_by) = match &wanted {
            None => (def.clone(), "none"),
            Some(wanted) => {
                if found.rows().is_some() {
                    let body = if wanted.follow_active {
                        json!({ "follow_active": true })
                    } else {
                        json!({ "build_dir": wanted.build_dir.clone().unwrap_or_default() })
                    };
                    let r = match send_signed(&c, &base, reqwest::Method::POST, format!("/plinth/v1/instances/{alias}/engine"), Some(&body)).await {
                        Ok(r) => r,
                        Err(e) => return Err(peer_error(e)),
                    };
                    let code = r.status();
                    let answer: Value = r.json().await.unwrap_or(Value::Null);
                    if !code.is_success() {
                        return Err(out::api_error(code.as_u16(), &answer, "the gateway refused the build choice"));
                    }
                    let updated = serde_json::from_value::<Instance>(answer["definition"].clone()).unwrap_or_else(|_| {
                        let mut d = def.clone();
                        d.engine = wanted.clone();
                        d
                    });
                    (updated, "gateway")
                } else if found.locked_without_registry() {
                    return Err(no_registry(&base));
                } else {
                    let mut updated = store.get(alias).map_err(manage_err)?;
                    updated.engine = wanted.clone();
                    store.put(&updated).map_err(manage_err)?;
                    let lock = gateway_lock::path(&lib);
                    let definition = store.path(alias).map(|p| p.display().to_string()).unwrap_or_else(|_| alias.to_string());
                    let note = if matches!(found.answer, Answer::Nothing) {
                        format!(
                            "no gateway holds {} (and nothing answers at {base}), so nothing routes yet: the next gateway start loads {definition}",
                            lock.display()
                        )
                    } else {
                        format!(
                            "no gateway holds {}; a service answers at {base}, but it does not route this library's instances. The next multi-instance gateway start for this library loads {definition}",
                            lock.display()
                        )
                    };
                    out::note(note);
                    (updated, "cli")
                }
            }
        };
        let report = engine_report(&lib, &updated, changing, written_by);
        if out::json() {
            out::print_json(report)?;
            return Ok(exit::OK);
        }
        print_engine_report(&report);
        Ok(exit::OK)
    })
}

/// The report `instance engine` prints, from the record as the writer left it: the file's choice,
/// the build a start resolves now, the engine's active pointer and every installed build.
fn engine_report(lib: &Library, def: &Instance, changed: bool, written_by: &str) -> Value {
    let sel = def.engine_selection(lib);
    let installed: Vec<Value> = engine_build::installed_builds(lib, def.engine.id)
        .into_iter()
        .map(|b| {
            let folder = b.build.dir_name();
            let active = sel.active.as_deref() == Some(folder.as_str());
            json!({
                "build": folder,
                "version": b.build.version,
                "backend": b.build.backend.as_str(),
                "commit": b.commit,
                "active": active,
            })
        })
        .collect();
    json!({
        "alias": def.alias,
        "engine": def.engine.id.as_str(),
        "configured": sel.configured.as_ref().map(|b| b.dir_name()),
        "follow_active": sel.follow_active,
        "build": build_word(def),
        "build_actual": sel.installed.as_ref().map(|b| b.build.dir_name()),
        "build_active": sel.active,
        "installed": installed,
        "problem": sel.problem,
        "changed": changed,
        "written_by": written_by,
    })
}

fn print_engine_report(r: &Value) {
    let text = |k: &str| r[k].as_str().unwrap_or("-").to_string();
    println!("instance {}: {} build choice", text("alias"), text("engine"));
    if r["follow_active"].as_bool().unwrap_or(false) {
        println!("    configured: follows the active build");
    } else if let Some(b) = r["configured"].as_str() {
        println!("    configured: {b}");
    } else {
        println!("    configured: no build selected yet");
    }
    match r["build_actual"].as_str() {
        Some(b) => println!("    a start uses: {b}"),
        None => println!("    a start uses: none (not installed)"),
    }
    if let Some(a) = r["build_active"].as_str() {
        println!("    active build: {a}");
    }
    let installed: Vec<String> = r["installed"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| b["build"].as_str().map(|w| if b["active"].as_bool().unwrap_or(false) { format!("{w} (active)") } else { w.to_string() }))
        .collect();
    println!("    installed: {}", if installed.is_empty() { "none".to_string() } else { installed.join(", ") });
    if let Some(p) = r["problem"].as_str() {
        println!("    ! {p}");
    }
    if r["changed"].as_bool().unwrap_or(false) {
        match r["written_by"].as_str() {
            Some("gateway") => println!("    the choice is written; a running instance keeps its build until restarted"),
            _ => println!("    the choice is written to the instance file"),
        }
    }
}

// ------------------------------------------------------------------------------------------------ create

fn create(a: CreateArgs) -> Res<u8> {
    if a.model.is_some() && a.definition.is_some() {
        return Err(out::usage("--model and --definition cannot be combined: --model builds the definition, --definition is one"));
    }
    if a.definition.is_some() {
        let extra = a.engine.is_some()
            || a.build.is_some()
            || a.follow_active
            || a.preset.is_some()
            || a.context.is_some()
            || a.devices.is_some()
            || !a.extra_arg.is_empty()
            || a.autoload.is_some()
            || a.model_alias.is_some()
            || a.keep_warm;
        if extra {
            return Err(out::usage("--definition is a whole record: with it, no --engine/--build/--follow-active/--preset/--context/--devices/--extra-arg/--autoload/--model-alias/--keep-warm is taken"));
        }
    }
    validate_alias(&a.alias).map_err(|reason| out::usage(format!("the instance alias {reason}")))?;
    let lib = a.lib.open()?;
    let def = match (&a.model, &a.definition) {
        (Some(_), None) => definition_from_model(&lib, &a)?,
        (None, Some(path)) => definition_from_file(path, &a.alias)?,
        (None, None) => {
            return Err(out::usage(
                "create needs --model <library-id> (a model the library holds) or --definition <file> (a whole instance record); see `plinth models list`",
            ))
        }
        (Some(_), Some(_)) => unreachable!("checked above"),
    };
    let store = InstanceStore::new(&lib);
    let rt = runtime()?;
    rt.block_on(async move {
        let c = client(Duration::from_secs(60))?;
        let found = gateway_of(&c, &lib).await?;
        let base = found.base.clone();
        let (row, written_by) = if found.rows().is_some() {
            // Read-your-writes (section 4.1): the gateway answers 201 only after the routing map
            // names the new alias, so a request issued after this returns is routed, never 404.
            let r = match send_signed(&c, &base, reqwest::Method::POST, "/plinth/v1/instances".to_string(), Some(&json!(def))).await {
                Ok(r) => r,
                Err(e) => return Err(peer_error(e)),
            };
            let code = r.status();
            let body: Value = r.json().await.unwrap_or(Value::Null);
            if !code.is_success() {
                return Err(out::api_error(code.as_u16(), &body, "the gateway refused the definition"));
            }
            let created: Instance = serde_json::from_value(body).unwrap_or_else(|_| def.clone());
            (instance_row(&created, None, &lib), "gateway")
        } else if found.locked_without_registry() {
            return Err(no_registry(&base));
        } else {
            // No gateway holds this library, so the command line is the writer (section 8). The
            // next gateway start loads the file before its first request. Create never edits an
            // existing definition: a changed definition is `remove` then `create` (section 4.6),
            // and the refusal uses the same `instance_alias_conflict` words as the route's.
            if store.exists(&def.alias) {
                let message = format!("the name {:?} is already used by instance {:?}; choose a different name", def.alias, def.alias);
                return Err(refusal(
                    Coded::new(Code::InstanceAliasConflict).with("alias", def.alias.clone()).with("other", def.alias.clone()),
                    message,
                    exit::CHECK_FAILED,
                ));
            }
            store.put(&def).map_err(manage_err)?;
            out::note(format!(
                "no gateway holds {} (and nothing answers at {base}), so nothing routes yet: the next gateway start loads {}",
                gateway_lock::path(&lib).display(),
                store.path(&def.alias).map(|p| p.display().to_string()).unwrap_or_else(|_| def.alias.clone())
            ));
            (instance_row(&def, None, &lib), "cli")
        };
        if out::json() {
            let mut out_row = row;
            out_row["created"] = json!(true);
            out_row["written_by"] = json!(written_by);
            out::print_json(out_row)?;
            return Ok(exit::OK);
        }
        print_instance(&row);
        match written_by {
            "gateway" => println!("created instance {}: the gateway routes it now; it is not started (`plinth instance start {}`)", row["alias"].as_str().unwrap_or("?"), row["alias"].as_str().unwrap_or("?")),
            _ => println!(
                "created instance {} in {}: nothing routes it yet; a gateway start loads it, and `plinth instance start {}` starts it then",
                row["alias"].as_str().unwrap_or("?"),
                store.dir().display(),
                row["alias"].as_str().unwrap_or("?")
            ),
        }
        Ok(exit::OK)
    })
}

/// Builds a definition from section 7's flags and the values section 1.2 names. Nothing is invented:
/// the model comes from the library, the build from the library's installed builds, and the launch
/// parameters keep the record's own defaults where a flag says nothing.
fn definition_from_model(lib: &Library, a: &CreateArgs) -> Res<Instance> {
    let wanted = a.model.clone().unwrap_or_default();
    let wanted = wanted.trim().replace('\\', "/");
    let row = manage::list_library_models(lib).into_iter().find(|m| m.id == wanted);
    let Some(row) = row else {
        let message = format!("no model {wanted:?} in the library {}: `plinth models list` names the ones it holds", lib.root().join("models").display());
        return Err(refusal(Coded::new(Code::ModelNotFound).with("id", wanted.clone()).with("known", json!([])), message, exit::MISSING));
    };
    let path = manage::resolve_model(lib, &row.id).map_err(manage_err)?;
    let engine_id: EngineId = match &a.engine {
        Some(e) => e.parse().map_err(out::usage)?,
        None => EngineId::LlamaCpp,
    };
    // Section 7: `create` validates that a build is present. A record that names no build could
    // never start (section 9), and section 1.2's all-null triple is what the *migration* writes when
    // it finds none — not something a person asked for here. Without `--build` the **active** build
    // is pinned (installed_builds puts it first): a new instance follows the person's current choice
    // instead of the newest folder. With `--follow-active` the record keeps following it instead.
    let installed = engine_build::installed_builds(lib, engine_id);
    let Some(active_or_first) = installed.first().cloned() else {
        let message = format!(
            "this library has no {} build installed, so nothing could start the instance: install one with `plinth engine install` (or pass --engine with an engine that is installed)",
            engine_id.label()
        );
        return Err(refusal(Coded::new(Code::NoBuild).with("engine", engine_id.label()), message, exit::CHECK_FAILED));
    };
    let engine_ref = if a.follow_active {
        EngineRef::follow_active(engine_id)
    } else {
        match &a.build {
            Some(word) => {
                let build = choose_installed_build(lib, engine_id, word).map_err(|detail| {
                    refusal(
                        Coded::new(Code::InstanceInvalid).with("detail", detail.clone()),
                        detail,
                        exit::CHECK_FAILED,
                    )
                })?;
                EngineRef::from_build(&build, lib)
            }
            // `installed_builds` puts the active build first: an implicit choice is the person's
            // current active build, not whichever folder is newest.
            None => EngineRef::from_build(&active_or_first, lib),
        }
    };
    let mut launch = LaunchParams::default();
    if let Some(p) = &a.preset {
        launch.preset = p.parse().map_err(out::usage)?;
    }
    launch.context = a.context;
    if let Some(d) = &a.devices {
        launch.devices = d.trim().to_string();
    }
    launch.extra_args = a.extra_arg.clone();
    // The tuning a script could only reach through `--extra-arg` until now. `threads` and the cache type are the record's own
    // fixed fields; the rest goes into `launch.tuning`, written as the `Tuning` type itself serialises them, so the file
    // round-trips through the same validation a hand-written record gets (`validate_launch`).
    let mut tuning = plinth_engines::types::Tuning {
        threads: a.threads,
        drafting: a.drafting.as_deref().map(crate::engines::parse_word).transpose()?,
        vram_reserve_mib: a.vram_reserve_mib,
        conversation_cache_mib: a.conversation_cache_mib.as_deref().map(crate::engines::parse_word).transpose()?,
        ..Default::default()
    };
    // the same ranges the record's own validation applies, said as a usage error before anything is written
    tuning.validate().map_err(out::usage)?;
    launch.threads = tuning.threads.take();
    if let Some(c) = &a.cache_type {
        launch.cache_type = Some(c.parse().map_err(out::usage)?);
    }
    if !tuning.is_empty() {
        launch.tuning = Some(serde_json::to_value(&tuning).map_err(|e| out::usage(format!("the tuning of this instance cannot be written: {e}")))?);
    }
    let model = ModelRef {
        // The digest record when it already knows the file; else none, and the first start hashes it
        // (section 1.3: `null` means "not hashed yet", never a guessed hash).
        sha256: model_digest::known(lib, &path),
        library_id: row.id,
        name: row.name,
        size_bytes: row.size_bytes,
        shards: row.shards,
    };
    let mut def = Instance::new(a.alias.trim(), a.model_alias.clone(), engine_ref, model, launch);
    def.auto_load = match a.autoload.as_deref() {
        None => AutoLoad::Deny,
        Some("allow") => AutoLoad::Allow,
        Some("deny") => AutoLoad::Deny,
        Some(o) => return Err(out::usage(format!("--autoload must be allow or deny, not {o:?}"))),
    };
    if a.keep_warm {
        def.keep_warm = KeepWarm::KeepWarm { idle_unload_minutes: 0 };
    }
    def.validate().map_err(|reason| invalid_definition(reason))?;
    Ok(def)
}

/// A definition this version cannot accept (section 4.6's `instance_invalid`), refused before any write:
/// bad alias syntax, a half-null engine triple, an unknown tuning field, a bad extra argument.
fn invalid_definition(reason: String) -> Box<dyn std::error::Error> {
    let message = format!("this definition cannot be accepted: {reason}");
    refusal(Coded::new(Code::InstanceInvalid).with("detail", reason), message, exit::CHECK_FAILED)
}

/// `--definition <file>`: a whole schema 1 record, read the way the management route reads a create
/// body (`POST /plinth/v1/instances`): `created_at`/`updated_at` are the server's, and `port`,
/// `last_run` and `last_exit` are diagnostics no create can claim.
fn definition_from_file(path: &Path, alias: &str) -> Res<Instance> {
    let bytes = std::fs::read(path)?;
    let mut v: Value = serde_json::from_slice(&bytes).map_err(|e| invalid_definition(format!("{} is not valid JSON: {e}", path.display())))?;
    let Some(obj) = v.as_object_mut() else {
        return Err(invalid_definition(format!("{} must hold one instance record", path.display())));
    };
    let named = obj.get("alias").and_then(Value::as_str).unwrap_or_default().trim().to_string();
    if !named.eq_ignore_ascii_case(alias.trim()) {
        return Err(out::usage(format!(
            "the definition {} names the instance {named:?}, but this command names {alias:?}: they must be the same",
            path.display()
        )));
    }
    let now = plinth_engines::library::utc_iso(std::time::SystemTime::now());
    obj.entry("created_at").or_insert_with(|| json!(now));
    obj.entry("updated_at").or_insert_with(|| json!(now));
    obj.remove("port");
    obj.remove("last_run");
    obj.remove("last_exit");
    let def: Instance = serde_json::from_value(v)
        .map_err(|e| invalid_definition(format!("{} is not an instance record this version accepts: {e}", path.display())))?;
    def.validate().map_err(invalid_definition)?;
    Ok(def)
}

// ------------------------------------------------------------------------------------------------ remove

fn remove(alias: &str, args: LibArgs) -> Res<u8> {
    validate_alias(alias).map_err(|reason| out::usage(format!("the instance alias {reason}")))?;
    let lib = args.open()?;
    let store = InstanceStore::new(&lib);
    let rt = runtime()?;
    rt.block_on(async move {
        let c = client(Duration::from_secs(60))?;
        let found = gateway_of(&c, &lib).await?;
        let base = found.base.clone();
        let target = format!("/plinth/v1/instances/{alias}");
        if found.rows().is_some() {
            // 200 only once the record and its ids are gone from the routing map (section 4.6);
            // 409 `instance_running` while it runs — Plinth never stops one to delete it.
            let r = match send_signed(&c, &base, reqwest::Method::DELETE, target, None).await {
                Ok(r) => r,
                Err(e) => return Err(peer_error(e)),
            };
            let code = r.status();
            let body: Value = r.json().await.unwrap_or(Value::Null);
            if !code.is_success() {
                return Err(out::api_error(code.as_u16(), &body, "the gateway refused the removal"));
            }
            removed_json(alias, "gateway")
        } else if found.locked_without_registry() {
            Err(no_registry(&base))
        } else {
            // Nothing holds the library, so nothing can be running from it; the file is the whole state.
            store.get(alias).map_err(manage_err)?;
            let gone = store.remove(alias).map_err(manage_err)?;
            if !gone {
                let message = format!("there is no instance called {alias:?} in {}", store.dir().display());
                return Err(refusal(Coded::new(Code::InstanceUnknown).with("alias", alias), message, exit::MISSING));
            }
            out::note(format!(
                "no gateway holds {} (and nothing answers at {base}): the definition is removed and nothing was routing it",
                gateway_lock::path(&lib).display()
            ));
            removed_json(alias, "cli")
        }
    })
}

fn removed_json(alias: &str, written_by: &str) -> Res<u8> {
    if out::json() {
        out::print_json(json!({ "alias": alias, "removed": true, "written_by": written_by }))?;
    } else {
        println!("removed instance {alias}");
    }
    Ok(exit::OK)
}

// ------------------------------------------------------------------------------------------------ start / stop / restart

#[derive(Clone, Copy, PartialEq)]
enum Driven {
    Start,
    Stop,
    Restart,
}

impl Driven {
    fn word(self) -> &'static str {
        match self {
            Driven::Start => "start",
            Driven::Stop => "stop",
            Driven::Restart => "restart",
        }
    }
}

fn drive(what: Driven, alias: &str, wait_secs: u64, args: LibArgs) -> Res<u8> {
    validate_alias(alias).map_err(|reason| out::usage(format!("the instance alias {reason}")))?;
    if wait_secs == 0 {
        return Err(out::usage("--wait-secs must be at least 1"));
    }
    // The library is read so a wrong `--library` is refused before the gateway is asked, and so the
    // library's own lock can say whether a gateway serves it at all (section 8); the gateway is the one
    // that acts.
    let lib = args.open()?;
    let rt = runtime()?;
    rt.block_on(async move {
        let c = client(Duration::from_secs(wait_secs))?;
        let found = gateway_of(&c, &lib).await?;
        let base = found.base.clone();
        if found.locked_without_registry() {
            return Err(no_registry(&base));
        }
        if found.rows().is_none() {
            // No process holds this library's lock, so no engine of this library runs anywhere: start
            // nothing from here (the gateway process owns the instance processes, section 2.3).
            return Err(nothing_running(&base));
        }
        let target = format!("/plinth/v1/instances/{alias}/{}", what.word());
        let t = Instant::now();
        let empty = json!({});
        let sent = send_signed(&c, &base, reqwest::Method::POST, target, Some(&empty));
        let Some(sent) = race_cancel(sent).await? else {
            out::note("cancelled while waiting for the gateway");
            return Ok(exit::CANCELLED);
        };
        let r = match sent {
            Ok(r) => r,
            Err(PeerError::Transport(e)) if down(&e) => return Err(nothing_running(&base)),
            Err(e) => return Err(peer_error(e)),
        };
        let code = r.status();
        let body: Value = r.json().await.unwrap_or(Value::Null);
        if !code.is_success() {
            return Err(out::api_error(code.as_u16(), &body, &format!("the gateway refused the {}", what.word())));
        }
        let ready_ms = u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX);
        let mut row = match what {
            Driven::Restart => {
                let start = live_row(&body["start"], &lib);
                let stop = live_row(&body["stop"], &lib);
                let mut row = start.clone();
                row["ready_ms"] = json!(ready_ms);
                row["stop"] = stop;
                row["start"] = start;
                row
            }
            _ => with_timing(live_row(&body, &lib), Some(ready_ms)),
        };
        row["operation"] = json!(what.word());
        if out::json() {
            out::print_json(row)?;
            return Ok(exit::OK);
        }
        match what {
            Driven::Start => {
                println!("instance {} is {}{}", row["alias"].as_str().unwrap_or(alias), row["state"].as_str().unwrap_or("?"), row["port"].as_u64().map(|p| format!(" on port {p}")).unwrap_or_default());
                println!("    waited {:.1}s", ready_ms as f64 / 1000.0);
            }
            Driven::Stop => println!("instance {} is {}", row["alias"].as_str().unwrap_or(alias), row["state"].as_str().unwrap_or("stopped")),
            Driven::Restart => {
                println!("instance {} restarted: stopped, then {}", row["alias"].as_str().unwrap_or(alias), row["state"].as_str().unwrap_or("?"));
                println!("    waited {:.1}s", ready_ms as f64 / 1000.0);
            }
        }
        if let Some(d) = row["run_dir"].as_str() {
            println!("    run folder: {d}");
        }
        Ok(exit::OK)
    })
}

// ------------------------------------------------------------------------------------------------ logs

fn logs(alias: &str, lines: usize, args: LibArgs) -> Res<u8> {
    validate_alias(alias).map_err(|reason| out::usage(format!("the instance alias {reason}")))?;
    let lines = lines.clamp(1, 10_000);
    let lib = args.open()?;
    let store = InstanceStore::new(&lib);
    let rt = runtime()?;
    rt.block_on(async move {
        let c = client(Duration::from_secs(30))?;
        let found = gateway_of(&c, &lib).await?;
        let base = found.base.clone();
        let (run_dir, tail, source) = if found.rows().is_some() {
                // The gateway knows which run is current (section 7), and reads its folder itself.
                let r = match read(&c, &base, &format!("/plinth/v1/instances/{alias}/logs?lines={lines}")).await {
                    Ok(r) => r,
                    Err(e) => return Err(peer_error(e)),
                };
                let code = r.status();
                let body: Value = r.json().await.unwrap_or(Value::Null);
                if !code.is_success() {
                    return Err(out::api_error(code.as_u16(), &body, "the gateway refused the log tail"));
                }
            let run_dir = body["run_dir"].as_str().map(str::to_string);
            (run_dir, body["tail"].as_str().unwrap_or_default().to_string(), "gateway")
        } else {
            // No gateway of this library to say which run is current: the record's own `last_run.run_dir`
            // is the last start, and its log files are on disk. Say plainly that nothing runs.
            let def = store.get(alias).map_err(manage_err)?;
            let Some(last) = &def.last_run else {
                let message = format!("instance {alias:?} has never run, so there is no run folder and no log to read");
                return Err(refusal(Coded::new(Code::InstanceNotRunning).with("alias", alias), message, exit::MISSING));
            };
            let dir = lib.root().join(&last.run_dir);
            let tail = supervisor::log_tail(&dir, lines);
            if found.locked_without_registry() {
                out::note(format!("the gateway at {base} holds this library's lock but serves no instance definitions; this is the log of the last run"));
            } else {
                out::note(format!(
                    "nothing is running: no process holds {}, so this is the log of the last run",
                    gateway_lock::path(&lib).display()
                ));
            }
            (Some(dir.to_string_lossy().replace('\\', "/")), tail, "disk")
        };
        if out::json() {
            out::print_json(json!({ "alias": alias, "lines": lines, "run_dir": run_dir, "tail": tail, "source": source }))?;
            return Ok(exit::OK);
        }
        match &run_dir {
            Some(d) => println!("run folder: {d}"),
            None => println!("instance {alias} has not run yet: no run folder"),
        }
        if tail.trim().is_empty() {
            eprintln!("no log lines in that run folder yet");
        } else {
            print!("{tail}");
            if !tail.ends_with('\n') {
                println!();
            }
        }
        Ok(exit::OK)
    })
}

// ------------------------------------------------------------------------------------------------ migrate

fn migrate(no_hash: bool, args: LibArgs) -> Res<u8> {
    let lib = args.open()?;
    let rt = runtime()?;
    rt.block_on(async move {
        let c = client(Duration::from_secs(600))?;
        let found = gateway_of(&c, &lib).await?;
        let base = found.base.clone();
        let (answer, written_by) = if found.rows().is_some() {
            // While a gateway holds the library, the migration is a command to it: it writes and
            // rebuilds the routing map before it answers (sections 4.1, 8).
            let r = match send_signed(&c, &base, reqwest::Method::POST, "/plinth/v1/instances/migrate".to_string(), Some(&json!({ "no_hash": no_hash }))).await {
                Ok(r) => r,
                Err(e) => return Err(peer_error(e)),
            };
            let code = r.status();
            let body: Value = r.json().await.unwrap_or(Value::Null);
            if !code.is_success() {
                return Err(out::api_error(code.as_u16(), &body, "the gateway refused the migration"));
            }
            (body, "gateway")
        } else if found.locked_without_registry() {
            return Err(no_registry(&base));
        } else {
            let outcome = migrate_default(&lib, None, no_hash).map_err(manage_err)?;
            let answer = migration_json(&outcome);
            if outcome.created() {
                out::note(format!(
                    "no gateway holds {} (and nothing answers at {base}), so nothing routes yet: the next gateway start loads instances/default.json",
                    gateway_lock::path(&lib).display()
                ));
            }
            (answer, "cli")
        };
        if out::json() {
            let mut v = answer;
            v["written_by"] = json!(written_by);
            out::print_json(v)?;
            return Ok(exit::OK);
        }
        if answer["created"].as_bool().unwrap_or(false) {
            println!("migrated the 0.1.x selection to {}", lib.instances_dir().join("default.json").display());
            println!("    backup of the old files: {}", answer["backup_dir"].as_str().unwrap_or("-"));
            for n in answer["notes"].as_array().into_iter().flatten() {
                println!("    ! {}", n.as_str().unwrap_or_default());
            }
        } else {
            println!("nothing was migrated: {}", answer["reason"].as_str().unwrap_or("-"));
        }
        Ok(exit::OK)
    })
}

/// The migration's outcome as one object, the same shape from the gateway and from this process.
fn migration_json(outcome: &MigrationOutcome) -> Value {
    match outcome {
        MigrationOutcome::Created { instance, backup_dir, notes } => json!({
            "created": true,
            "alias": instance.alias,
            "state": "stopped",
            "backup_dir": backup_dir.to_string_lossy().replace('\\', "/"),
            "notes": notes,
            "reason": null,
        }),
        MigrationOutcome::AlreadyExists { alias } => json!({
            "created": false,
            "alias": alias,
            "state": null,
            "backup_dir": null,
            "notes": [],
            "reason": format!("instances/{alias}.json already exists: the migration is idempotent and wrote nothing"),
        }),
        MigrationOutcome::Skipped { reason } => json!({
            "created": false,
            "alias": null,
            "state": null,
            "backup_dir": null,
            "notes": [],
            "reason": reason,
        }),
    }
}
