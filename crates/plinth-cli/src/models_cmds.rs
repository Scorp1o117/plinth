//! `plinth serve`, `plinth models`, `plinth autoload` and `plinth bench`: the per-model settings, the
//! resource check, auto-load on request and the speed test of plinth-engines.
//!
//! `models`, `autoload show|set` and `bench results` work on the library's files and need no running
//! server. `bench run` talks to a running gateway's `/plinth/v1` API.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use clap::{Args, Subcommand};
use plinth_engines::autoload::AutoLoadConfig;
use plinth_engines::bench::{self, BenchResult};
use plinth_core::msg::Code;
use plinth_engines::fit;
use plinth_engines::gateway::{Gateway, GatewayConfig};
use plinth_engines::host::EngineHost;
use plinth_engines::instances::MigrationOutcome;
use plinth_engines::manage::{self, HostManager};
use plinth_engines::modelmeta::{self, AutoLoadPolicy, LaunchProfile, MmprojSetting, ModelStore};
use plinth_engines::recommend::{self, EngineChoice};
use plinth_engines::types::LaunchOptions;
use plinth_engines::{EngineId, HardwareFacts, ModelFiles, PresetId};
use serde_json::{json, Value};

use crate::engines::{gb, order_json, order_line, parse_word, shutdown_host, stop_signal, LibraryArgs};
use crate::out::{self, exit};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// A refusal of the management code, with its own message code (so `--json` and the exit code can tell "no such model" from the rest).
fn err(e: manage::ManageError) -> Box<dyn std::error::Error> {
    Box::new(out::CliError::new(e.coded(), format!("{} ({})", e.message, e.code)))
}

fn runtime() -> Res<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread().enable_all().build()?)
}

fn yes(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        "no"
    }
}

// ---------------------------------------------------------------- serve

#[derive(Args)]
pub struct ServeArgs {
    #[command(flatten)]
    lib: LibraryArgs,
    /// Gateway address. Default: the gateway port saved by the Plinth app (17870 unless changed there) on 127.0.0.1; 0.0.0.0 or a LAN address needs an access key.
    #[arg(long)]
    listen: Option<SocketAddr>,
    #[command(flatten)]
    remote: crate::remote::RemoteArgs,
    /// Seconds a request waits for an auto-loaded model (saved in <library>/autoload.json).
    #[arg(long)]
    auto_load_timeout: Option<u64>,
    /// Stop a model that auto-load started after this many idle minutes; 0 = never (saved).
    #[arg(long)]
    idle_unload_minutes: Option<u32>,
    /// Let requests from other devices auto-load a model even when remote management is off (saved).
    #[arg(long)]
    allow_remote_auto_load: Option<bool>,
    /// Let a request stop the running model and load the one it names, when no other request is in flight (saved).
    #[arg(long)]
    switch_models: Option<bool>,
    /// Serve the instance definitions under `<library>/instances` through the 0.1.9 registry instead of the
    /// single-model flow: `/plinth/v1/instances` creates, starts, stops and removes instances, and requests are
    /// routed by instance (docs/instances-v1.md). Without this flag the 0.1.7 behaviour is unchanged.
    #[arg(long)]
    instances: bool,
}

/// The gateway and the management API with no model loaded. A request for a model whose auto-load is
/// `allow` starts it.
pub fn serve(args: ServeArgs) -> Res<u8> {
    let lib = args.lib.library()?;
    let listen = crate::defaults::listen(args.listen);
    let security = crate::remote::resolve(&args.remote, listen)?;
    crate::remote::print_exemption_warning(security.remote, security.lan_require_key, security.loopback_exempt);
    let remote = security.remote;
    let as_json = out::json();
    let rt = runtime()?;
    rt.block_on(async move {
        let cfg = GatewayConfig {
            listen,
            security,
            local_token: crate::instance::hosted_local_token(),
            api_thinking_off: crate::defaults::api_thinking_off(),
            ..Default::default()
        };
        let gw = Gateway::start(cfg).await?;
        // `plinth stop` (POST /plinth/v1/shutdown, this PC only) ends this process like Ctrl+C does
        let shutdown = crate::instance::install_shutdown(&gw);
        let host = Arc::new(EngineHost::new(lib.clone(), gw));
        // every engine from the library: a request may load any installed, prepared engine (nothing is installed or converted for it)
        let manager = HostManager::attach_library(&host);
        // The 0.1.9 registry (docs/instances-v1.md sections 2.3, 4.6, 6.3), when asked for: the definitions under
        // `<library>/instances`, the 0.1.x migration run once here (backup first, `default` only when no instance exists),
        // the routing map, and the launcher that turns a definition into a launch. Without `--instances` nothing of this
        // is built and the gateway serves the 0.1.7 single-model flow exactly as before.
        let attached = if args.instances {
            // One gateway per library (docs/instances-v1.md section 8): the library's `.gateway.lock` comes
            // first, before the migration writes anything. A second process told to listen on another port
            // is refused here, naming the gateway that already serves this library; nothing was started.
            match plinth_engines::instances::attach(&host.gateway, &host.library, manager.clone(), None, false) {
                Ok(a) => {
                    if let Some(note) = a.lock.reclaimed_note() {
                        out::note(note);
                    }
                    Some(a)
                }
                Err(e) => return Err(err(e)),
            }
        } else {
            None
        };
        if args.auto_load_timeout.is_some() || args.idle_unload_minutes.is_some() || args.allow_remote_auto_load.is_some() || args.switch_models.is_some() {
            let mut cfg = manager.auto_load_config();
            if let Some(v) = args.auto_load_timeout {
                cfg.timeout_secs = v;
            }
            if let Some(v) = args.idle_unload_minutes {
                cfg.idle_unload_minutes = v;
            }
            if let Some(v) = args.allow_remote_auto_load {
                cfg.allow_remote = v;
            }
            if let Some(v) = args.switch_models {
                cfg.switch_on_request = v;
            }
            manager.set_auto_load_config(cfg).map_err(err)?;
        }
        let cfg = manager.auto_load_config();
        let base = format!("http://{}", host.gateway.addr());
        let allowed: Vec<_> = manage::list_library_models(&lib).into_iter().filter(|m| m.auto_load == AutoLoadPolicy::Allow).collect();
        // What the registry wire did, for `--json` and for a person: the migration's outcome (§6.3) is part of it.
        let instances_count = match &attached {
            Some(a) => a.registry.list().await.len(),
            None => 0,
        };
        let instances_view = attached.as_ref().map(|a| {
            let migration = match &a.migration {
                Ok(MigrationOutcome::Created { instance, backup_dir, notes }) => json!({
                    "outcome": "created", "alias": instance.alias,
                    "backup_dir": backup_dir.display().to_string(), "notes": notes,
                }),
                Ok(MigrationOutcome::AlreadyExists { alias }) => json!({"outcome": "already_exists", "alias": alias}),
                Ok(MigrationOutcome::Skipped { reason }) => json!({"outcome": "skipped", "reason": reason}),
                Err(e) => json!({"outcome": "failed", "error": e.message, "code": e.code}),
            };
            json!({"migration": migration, "count": instances_count})
        });
        if as_json {
            crate::instance::wait_listening(host.gateway.addr()).await;
            let url = crate::instance::base_url(host.gateway.addr());
            out::event(
                "ready",
                json!({
                    "url": url, "api_base": format!("{url}/v1"), "messages_url": format!("{url}/v1/messages"), "management_url": format!("{url}/plinth/v1"),
                    "instances_url": format!("{url}/plinth/v1/instances"),
                    "model": Value::Null, "engine": Value::Null, "pid": std::process::id(), "engine_pid": Value::Null, "port": host.gateway.addr().port(),
                    "auto_load": cfg,
                    "instances": instances_view,
                    "auto_load_models": allowed.iter().map(|m| json!({ "id": m.id, "api_name": m.api_name })).collect::<Vec<_>>(),
                    "remote": if remote { crate::remote::remote_info(host.gateway.addr()) } else { Value::Null },
                }),
            );
        } else {
            println!("Serving {base}  (OpenAI API {base}/v1, management API {base}/plinth/v1). No model is loaded.");
            if let Some(v) = &instances_view {
                let m = &v["migration"];
                match m["outcome"].as_str().unwrap_or("") {
                    "created" => println!(
                        "Instances: the 0.1.x selection was migrated to instance {} (the old files were copied to {}). {} definition(s) in <library>/instances.",
                        m["alias"].as_str().unwrap_or("?"),
                        m["backup_dir"].as_str().unwrap_or("?"),
                        v["count"],
                    ),
                    "already_exists" => println!("Instances: {} definition(s) in <library>/instances; nothing to migrate.", v["count"]),
                    "skipped" => println!(
                        "Instances: nothing to migrate ({}). /v1 answers 503 no_model_running until an instance is created.",
                        m["reason"].as_str().unwrap_or("no reason given"),
                    ),
                    _ => println!("Instances: the 0.1.x migration could not run: {}.", m["error"].as_str().unwrap_or("unknown error")),
                }
                println!("  create/start/stop/remove them at {base}/plinth/v1/instances (requests are routed by instance).");
            } else {
                println!(
                    "Auto-load: wait up to {} s, idle unload {}, other devices {}, switching models on request {}.",
                    cfg.timeout_secs,
                    if cfg.idle_unload_minutes == 0 { "off".to_string() } else { format!("after {} min", cfg.idle_unload_minutes) },
                    if cfg.allow_remote { "allowed" } else { "need management access" },
                    if cfg.switch_on_request { "on" } else { "off" },
                );
                if allowed.is_empty() {
                    println!("No model has auto-load set to allow yet: plinth models auto-load <model> allow --library ...");
                }
                for m in &allowed {
                    println!("  auto-loads on request: {}  (name in requests: {})", m.id, m.api_name);
                }
            }
            if remote {
                println!("Remote access is ON: every request needs the access key.");
                crate::remote::print_remote_info(host.gateway.addr());
            }
            println!("Press Ctrl+C to stop.");
        }
        let reason = crate::instance::wait_for_stop(&shutdown).await;
        if as_json {
            out::event("stopping", json!({ "reason": reason }));
        }
        match host.stop().await {
            Ok(s) if as_json => out::event("stopped", json!({ "id": s.id, "engine_pid": s.pid, "engine_port": s.port })),
            Ok(s) => println!("Stopped {} (port {} is free).", s.id, s.port),
            Err(_) if as_json => out::event("stopped", json!({ "id": Value::Null })),
            Err(_) => {}
        }
        shutdown_host(host).await;
        Ok::<u8, Box<dyn std::error::Error>>(exit::OK)
    })
}
// ---------------------------------------------------------------- models

#[derive(Subcommand)]
pub enum ModelsCommand {
    /// Models in the library with their saved settings (auto-load, projector, profiles).
    List {
        #[command(flatten)]
        lib: LibraryArgs,
    },
    /// Allow or deny starting this model when a request names it.
    AutoLoad {
        #[command(flatten)]
        lib: LibraryArgs,
        /// Model id, as `plinth models list` prints it (owner/repo/revision/file.gguf).
        model: String,
        /// allow or deny
        policy: String,
    },
    /// Vision projector: auto (use the one beside the model), none (vision off) or a projector id.
    Vision {
        #[command(flatten)]
        lib: LibraryArgs,
        model: String,
        /// auto, none, or the id of a projector file (see `plinth models projectors`)
        choice: String,
    },
    /// Projector files in the library.
    Projectors {
        #[command(flatten)]
        lib: LibraryArgs,
    },
    /// Saved launch profiles of a model.
    Profile {
        #[command(subcommand)]
        command: ProfileCommand,
    },
    /// Estimate memory without starting the model. Exit 0 includes uncertain estimates. Exit 2 reports a failed check. Memory warnings never block auto-load.
    #[command(after_long_help = "Example:\n  plinth models fit Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf --library . --json")]
    Fit {
        #[command(flatten)]
        lib: LibraryArgs,
        model: String,
        /// A saved profile (default: the model's default profile).
        #[arg(long)]
        profile: Option<String>,
        #[arg(long)]
        context: Option<u32>,
        /// Ask about another engine: llama_cpp, strata, polystrata or basalt. This question only — nothing is saved, no
        /// profile is changed and no start is planned. Without it the answer is for the engine a request would start.
        #[arg(long)]
        engine: Option<String>,
    },
    /// Is this GGUF shard 1 the old MTP shard, and does a small patch upgrade it? Read-only.
    #[command(after_long_help = "Example:\n  plinth models mtp-check --library .\n  plinth models mtp-check Qwen4-35B-A3B-UD-Q4_K_XL/main/model-00001-of-00005.gguf --hash --json")]
    MtpCheck {
        #[command(flatten)]
        lib: LibraryArgs,
        /// A model id as `plinth models list` prints it, or the path of a shard file. Default: every model in the library.
        model: Option<String>,
        /// Read a candidate's bytes once when Plinth has no valid SHA-256 for it (a full hash of 12.9-40.5 GB: the pinned tiers' shards).
        #[arg(long)]
        hash: bool,
    },
    /// Upgrade an old shard 1 with the pinned BPDELTA1 patch: download it, verify it, patch, verify the result.
    #[command(after_long_help = "Example:\n  plinth models mtp-upgrade Qwen4-35B-A3B-UD-Q4_K_XL/main/model-00001-of-00005.gguf --library .\n  plinth models mtp-upgrade ... --in-place --yes")]
    MtpUpgrade {
        #[command(flatten)]
        lib: LibraryArgs,
        /// The model id (as `plinth models list` prints it) or the shard file's path.
        model: String,
        /// Patch the file in place: needs the patch size twice as free (the safe route needs a second copy of the shard).
        #[arg(long)]
        in_place: bool,
        /// Do it. Without this the plan is printed and nothing is written.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
pub enum ProfileCommand {
    /// List the profiles of a model.
    List {
        #[command(flatten)]
        lib: LibraryArgs,
        model: String,
    },
    /// Create or replace a profile.
    Save {
        #[command(flatten)]
        lib: LibraryArgs,
        model: String,
        name: String,
        /// Default: llama_cpp. With `--merge`, omitted keeps the saved engine.
        #[arg(long)]
        engine: Option<String>,
        /// balanced, long_context or low_vram. Default: balanced. With `--merge`, omitted keeps the saved preset.
        #[arg(long)]
        preset: Option<String>,
        #[arg(long)]
        context: Option<u32>,
        #[arg(long)]
        gpu_layers: Option<u32>,
        #[arg(long)]
        n_cpu_moe: Option<u32>,
        /// The name clients use in the `model` field.
        #[arg(long)]
        alias: Option<String>,
        /// Start the model as an embeddings server.
        #[arg(long)]
        embedding: bool,
        /// Draft model id for speculative decoding.
        #[arg(long)]
        draft_model: Option<String>,
        /// Use the model's own MTP head for speculative decoding.
        #[arg(long)]
        mtp: bool,
        /// Conversation-memory type: f16, q8_0, q4_0, or nvfp4 (PolyStrata only: its `--kv nvfp4`); llama.cpp b12971 also takes f32,
        /// bf16, f8_e4m3, q4_1, iq4_nl, q5_0 and q5_1. Omitted is Plinth's own
        /// choice for the engine.
        #[arg(long, value_name = "TYPE")]
        cache_type: Option<String>,
        /// Flash Attention: on or off. Omitted leaves it to the engine.
        #[arg(long, value_name = "on|off")]
        flash_attn: Option<String>,
        /// Tokens processed together.
        #[arg(long)]
        batch_size: Option<u32>,
        /// CPU threads. Omitted is every physical core.
        #[arg(long)]
        threads: Option<u32>,
        /// Speculative decoding on PolyStrata: auto (the default), mtp or off. Omitted is auto: the engine's own behaviour, which
        /// uses the model's MTP when the file has it and runs its normal path when it does not, with nothing forced off. mtp asks
        /// for the MTP explicitly and adds PolyStrata's draft vocabulary and 4-bit draft head when its control folder ships them;
        /// off is the only choice that passes `--no-draft`.
        #[arg(long, value_name = "off|auto|mtp")]
        drafting: Option<String>,
        /// Conversation cache of the Strata engines (`--conversation-cache-mib`): a number of MiB, `0` to keep it off, or `auto`
        /// for the engine to size it from the RAM free once the model is loaded. Omitted writes no flag, so the engine keeps its
        /// own default — the cache off on the PolyStrata builds checked so far (issue #288).
        #[arg(long, value_name = "auto|0|MiB")]
        conversation_cache_mib: Option<String>,
        /// Make this the default profile of the model.
        #[arg(long)]
        default: bool,
        /// Keep the omitted settings of an existing profile and change only the flags given here. Boolean flags such as `--embedding` and `--mtp` can be turned on this way, not cleared.
        #[arg(long)]
        merge: bool,
    },
    /// Delete a profile.
    Delete {
        #[command(flatten)]
        lib: LibraryArgs,
        model: String,
        name: String,
    },
    /// Choose the default profile (`none` clears it).
    Default {
        #[command(flatten)]
        lib: LibraryArgs,
        model: String,
        name: String,
    },
}

pub fn models(cmd: ModelsCommand) -> Res<u8> {
    match cmd {
        ModelsCommand::List { lib } => {
            let lib = lib.library()?;
            let rows = manage::list_library_models(&lib);
            if out::json() {
                out::print_json(json!({ "models": rows.iter().map(|m| serde_json::to_value(m).unwrap_or(Value::Null)).collect::<Vec<_>>() }))?;
                return Ok(exit::OK);
            }
            if rows.is_empty() {
                println!("No models in the library {}.", lib.root().display());
            }
            for m in rows {
                println!("{}  ({}, {} part(s))", m.id, gb(m.size_bytes), m.shards);
                println!(
                    "    name in requests: {}   auto-load: {}   vision: {}{}",
                    m.api_name,
                    if m.auto_load == AutoLoadPolicy::Allow { "allow" } else { "deny" },
                    yes(m.vision),
                    m.mmproj.as_deref().map(|p| format!(" ({p}, {:?})", m.mmproj_source)).unwrap_or_default(),
                );
                if !m.profiles.is_empty() {
                    println!("    profiles: {}   default: {}", m.profiles.join(", "), m.default_profile.as_deref().unwrap_or("-"));
                }
                if let Some(e) = &m.settings_error {
                    println!("    ! saved settings not usable: {e}");
                }
            }
            Ok(exit::OK)
        }
        ModelsCommand::AutoLoad { lib, model, policy } => {
            let lib = lib.library()?;
            let p = match policy.as_str() {
                "allow" => AutoLoadPolicy::Allow,
                "deny" => AutoLoadPolicy::Deny,
                o => return Err(out::usage(format!("policy must be allow or deny, not {o:?}"))),
            };
            ModelStore::new(&lib).set_auto_load(&model, p).map_err(err)?;
            if out::json() {
                out::print_json(json!({ "model": model, "auto_load": policy }))?;
            } else {
                println!("{model}: auto-load {policy}");
            }
            Ok(exit::OK)
        }
        ModelsCommand::Vision { lib, model, choice } => {
            let lib = lib.library()?;
            let s = match choice.as_str() {
                "auto" => MmprojSetting::Auto,
                "none" => MmprojSetting::Off,
                file => MmprojSetting::File { file: file.to_string() },
            };
            ModelStore::new(&lib).set_mmproj(&model, s).map_err(err)?;
            let row = manage::list_library_models(&lib).into_iter().find(|m| m.id == model);
            if out::json() {
                out::print_json(json!({
                    "model": model, "choice": choice, "vision": row.as_ref().map(|m| m.vision), "mmproj": row.as_ref().and_then(|m| m.mmproj.clone()),
                }))?;
                return Ok(exit::OK);
            }
            match row {
                Some(m) => println!("{model}: vision {} {}", yes(m.vision), m.mmproj.as_deref().unwrap_or("")),
                None => println!("{model}: saved"),
            }
            Ok(exit::OK)
        }
        ModelsCommand::Projectors { lib } => {
            let list = manage::list_projectors(&lib.library()?);
            if out::json() {
                out::print_json(json!({ "projectors": list }))?;
                return Ok(exit::OK);
            }
            for p in list {
                println!("{p}");
            }
            Ok(exit::OK)
        }
        ModelsCommand::Profile { command } => profile(command),
        ModelsCommand::Fit { lib, model, profile, context, engine } => fit_cmd(lib, &model, profile.as_deref(), context, engine.as_deref()),
        ModelsCommand::MtpCheck { lib, model, hash } => mtp_check(lib, model.as_deref(), hash),
        ModelsCommand::MtpUpgrade { lib, model, in_place, yes } => mtp_upgrade(lib, &model, in_place, yes),
    }
}

/// A model id or a file path, as the MTP commands take them.
fn mtp_path(lib: &plinth_engines::Library, model: &str) -> Res<std::path::PathBuf> {
    let p = std::path::PathBuf::from(model);
    if p.is_file() {
        return Ok(p);
    }
    manage::resolve_model(lib, model).map_err(err)
}

/// Progress for a 12.9-40.5 GB read and a patch download: one line per event, on stderr, so `--json` stays clean.
struct CliProgress;

impl plinth_engines::adapter::Progress for CliProgress {
    fn event(&self, e: plinth_engines::adapter::ProgressEvent) {
        let pct = e.total_bytes.filter(|t| *t > 0).map(|t| e.done_bytes as f64 * 100.0 / t as f64).unwrap_or(0.0);
        eprintln!("  {:5.1}%  {}", pct, e.message.unwrap_or(e.task));
    }

    fn cancelled(&self) -> bool {
        false
    }
}

fn mtp_check(lib: LibraryArgs, model: Option<&str>, hash: bool) -> Res<u8> {
    let lib = lib.library()?;
    let mut rows = Vec::new();
    match model {
        Some(m) => {
            let path = mtp_path(&lib, m)?;
            let c = if hash {
                plinth_engines::mtp::check_hashed(&lib, &path, &CliProgress)?
            } else {
                plinth_engines::mtp::check(&lib, &path)?
            };
            let mut v = c.json();
            v["path"] = json!(path.display().to_string());
            rows.push(v);
        }
        None => {
            // The library's own search: each model folder is read through plinth_runtime::library::folder_files, so a model imported
            // from another volume (whose bytes stay where the user keeps them) is seen under the path its bytes are at, and a source
            // that is gone is not listed at all.
            let found = if hash {
                plinth_engines::mtp::library_shards_hashed(&lib, &CliProgress)?
            } else {
                plinth_engines::mtp::library_shards(&lib)?
            };
            for f in found {
                // A candidate whose recorded content is neither shard of its tier is reported by name, never as that tier.
                if f.check.state == plinth_engines::mtp::State::NotOurs {
                    continue;
                }
                let mut v = f.check.json();
                v["path"] = json!(f.path.display().to_string());
                rows.push(v);
            }
        }
    }
    if out::json() {
        out::print_json(json!({ "models": rows }))?;
        return Ok(exit::OK);
    }
    if rows.is_empty() {
        println!("No shard 1 of a tier with a pinned MTP patch is in the library {}.", lib.root().display());
        return Ok(exit::OK);
    }
    for r in &rows {
        let state = r["state"].as_str().unwrap_or("unknown");
        println!("{}  {state}", r["path"].as_str().unwrap_or_default());
        match state {
            "old" => println!(
                "    old MTP shard of {}: a {} patch upgrades it in place of a {} re-download (patch SHA-256 {})",
                r["tier"].as_str().unwrap_or_default(),
                gb(r["patch_bytes"].as_u64().unwrap_or(0)),
                gb(r["size_bytes"].as_u64().unwrap_or(0)),
                r["patch_sha256"].as_str().unwrap_or_default()
            ),
            "up_to_date" => println!("    already has the new MTP weights; nothing to do"),
            "unknown" => println!("    no valid SHA-256 yet: run again with --hash to read the file once ({} to read)", gb(r["size_bytes"].as_u64().unwrap_or(0))),
            "not_ours" => match r["candidate_tier"].as_str() {
                // the name and size of a tier's shard 1 with another content: reported as an unknown file, never as that tier
                Some(tier) => println!("    its name and size are those of {tier}, but its SHA-256 is neither that shard's old nor its new content: it is an unknown file and is left alone"),
                None => println!("    not a shard of a tier Plinth has an MTP patch for (or a file the user changed): left alone"),
            },
            _ => {}
        }
    }
    Ok(exit::OK)
}

fn mtp_upgrade(lib: LibraryArgs, model: &str, in_place: bool, yes: bool) -> Res<u8> {
    let lib = lib.library()?;
    let path = mtp_path(&lib, model)?;
    let mode = if in_place { plinth_engines::mtp::Mode::InPlace } else { plinth_engines::mtp::Mode::Safe };
    if !yes {
        // The dry run: the plan, from the recorded digest only (nothing is read, nothing is written).
        let p = plinth_engines::mtp::plan(&lib, &path, in_place)?;
        if out::json() {
            out::print_json(json!({ "dry_run": true, "writes_nothing": true, "plan": p.json() }))?;
            return Ok(exit::OK);
        }
        println!("Would upgrade {}", path.display());
        println!("  download {} (SHA-256 {}, from {})", gb(p.patch_bytes), p.tier.patch_sha256, p.tier.repo);
        println!("  mode {}: needs {} free, {} is free", p.mode.as_str(), gb(p.needs_bytes), gb(p.free_bytes));
        println!("  the file becomes {} bytes with SHA-256 {} (checked after the patch)", p.shard_bytes, p.tier.new_sha256);
        println!("Nothing was downloaded or written. Run it with --yes.");
        return Ok(exit::OK);
    }
    let dl = plinth_engines::download::RuntimeDownloader::new(lib.root())?;
    let out = plinth_engines::mtp::upgrade(&lib, &path, mode, &dl, &CliProgress)?;
    if out::json() {
        out::print_json(json!({ "ok": true, "outcome": out.json() }))?;
    } else {
        println!("The MTP upgrade of {} is done ({}): the new shard was verified.", out.path.display(), out.mode.as_str());
    }
    Ok(exit::OK)
}

fn profile(cmd: ProfileCommand) -> Res<u8> {
    match cmd {
        ProfileCommand::List { lib, model } => {
            let meta = ModelStore::new(&lib.library()?).get(&model).map_err(err)?;
            if out::json() {
                out::print_json(json!({ "model": model, "default_profile": meta.default_profile, "profiles": meta.profiles }))?;
                return Ok(exit::OK);
            }
            if meta.profiles.is_empty() {
                println!("{model} has no saved profiles.");
            }
            for p in &meta.profiles {
                let mark = if meta.default_profile.as_deref() == Some(p.name.as_str()) { " (default)" } else { "" };
                println!("{}{mark}: {}", p.name, serde_json::to_string(p)?);
            }
            Ok(exit::OK)
        }
        ProfileCommand::Save {
            lib,
            model,
            name,
            engine,
            preset,
            context,
            gpu_layers,
            n_cpu_moe,
            alias,
            embedding,
            draft_model,
            mtp,
            cache_type,
            flash_attn,
            batch_size,
            threads,
            drafting,
            conversation_cache_mib,
            default,
            merge,
        } => {
            let lib = lib.library()?;
            let store = ModelStore::new(&lib);
            let engine_choice: Option<EngineId> = engine.as_deref().map(parse_word).transpose()?;
            let preset_choice: Option<PresetId> = preset.as_deref().map(parse_word).transpose()?;
            let flash_choice = match flash_attn.as_deref() {
                None => None,
                Some("on") => Some(true),
                Some("off") => Some(false),
                Some(other) => return Err(out::usage(format!("--flash-attn must be on or off; it is {other:?}")).into()),
            };
            let cache_choice: Option<plinth_engines::CacheType> = cache_type.as_deref().map(parse_word).transpose()?;
            let drafting_choice: Option<plinth_engines::Drafting> = drafting.as_deref().map(parse_word).transpose()?;
            let conversation_cache_choice: Option<plinth_engines::ConversationCache> = conversation_cache_mib.as_deref().map(parse_word).transpose()?;
            let apply = |p: &mut LaunchProfile| {
                if let Some(e) = engine_choice {
                    p.engine = e;
                }
                if let Some(pr) = preset_choice {
                    p.preset = pr;
                }
                if context.is_some() {
                    p.context = context;
                }
                if gpu_layers.is_some() {
                    p.gpu_layers = gpu_layers;
                }
                if n_cpu_moe.is_some() {
                    p.n_cpu_moe = n_cpu_moe;
                }
                if let Some(a) = &alias {
                    p.alias = Some(a.clone());
                }
                if embedding {
                    p.embedding = true;
                }
                if let Some(d) = &draft_model {
                    p.draft_model = Some(d.clone());
                }
                if mtp {
                    p.mtp = true;
                }
                if let Some(c) = cache_choice {
                    p.tuning.cache_type = Some(c);
                }
                if let Some(f) = flash_choice {
                    p.tuning.flash_attn = Some(f);
                }
                if batch_size.is_some() {
                    p.tuning.batch = batch_size;
                }
                if threads.is_some() {
                    p.tuning.threads = threads;
                }
                if let Some(d) = drafting_choice {
                    p.tuning.drafting = Some(d);
                }
                if let Some(c) = conversation_cache_choice {
                    p.tuning.conversation_cache_mib = Some(c);
                }
            };
            let p = if merge {
                store
                    .update(&model, |m| {
                        let mut p = m.profile(&name).cloned().unwrap_or_else(|| LaunchProfile::new(name.clone()));
                        apply(&mut p);
                        match m.profiles.iter_mut().find(|slot| slot.name == p.name) {
                            Some(slot) => *slot = p.clone(),
                            None => m.profiles.push(p.clone()),
                        }
                        Ok(p)
                    })
                    .map_err(err)?
            } else {
                let mut p = LaunchProfile::new(name.clone());
                apply(&mut p);
                store.save_profile(&model, p.clone()).map_err(err)?;
                p
            };
            if default {
                store.set_default_profile(&model, Some(&name)).map_err(err)?;
            }
            if out::json() {
                out::print_json(json!({ "model": model, "profile": p, "default": default }))?;
            } else {
                println!("{model}: profile {name} saved{}", if default { " and set as default" } else { "" });
            }
            Ok(exit::OK)
        }
        ProfileCommand::Delete { lib, model, name } => {
            ModelStore::new(&lib.library()?).delete_profile(&model, &name).map_err(err)?;
            if out::json() {
                out::print_json(json!({ "model": model, "deleted": name }))?;
            } else {
                println!("{model}: profile {name} deleted");
            }
            Ok(exit::OK)
        }
        ProfileCommand::Default { lib, model, name } => {
            let n = if name == "none" { None } else { Some(name.as_str()) };
            ModelStore::new(&lib.library()?).set_default_profile(&model, n).map_err(err)?;
            if out::json() {
                out::print_json(json!({ "model": model, "default_profile": n }))?;
            } else {
                println!("{model}: default profile {}", n.unwrap_or("cleared"));
            }
            Ok(exit::OK)
        }
    }
}

fn fit_cmd(lib_args: LibraryArgs, model: &str, profile: Option<&str>, context: Option<u32>, engine: Option<&str>) -> Res<u8> {
    let lib = lib_args.library()?;
    let mut launch = modelmeta::resolve_launch(&lib, model, profile, false).map_err(err)?;
    if context.is_some() {
        launch.options.context = context;
    }
    // `--engine` is this question only: the answer is made for that engine, and nothing is saved or changed.
    let asked = engine.map(parse_word::<EngineId>).transpose()?;
    let hw = HardwareFacts::probe_basic();
    // A saved profile (an engine the person chose) wins. Without one this is the question auto-load asks, so the engine is the order's
    // first entry that can start right now: a request never starts a conversion. The whole order is in the output, with the entries that
    // would have to convert first marked, so the recommendation is visible even when it cannot be used yet.
    let mut order: Vec<EngineChoice> = Vec::new();
    let mut needs: Vec<EngineId> = Vec::new();
    let mut chosen = asked.unwrap_or(launch.engine);
    let path = &launch.model_path;
    let model = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ninfer")) {
        plinth_engines::ninfer::model_files(path)
    } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("basalt")) {
        plinth_engines::basalt::native_pack::model_files(path)
    } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("strata")) {
        plinth_engines::strata::native_model(path)
    } else {
        ModelFiles::from_gguf(path)
    };
    if let Ok(m) = &model {
        let (o, ready) = order_for(&lib_args, m, &hw, &launch.options);
        if asked.is_none() && launch.profile.is_none() {
            let shape = recommend::ModelShape::of(m);
            chosen = if shape.ninfer_pack {
                EngineId::Ninfer
            } else if shape.basalt_pack {
                EngineId::Basalt
            } else if shape.native_pack {
                EngineId::Strata
            } else {
                recommend::first_ready(&o, |id| ready.contains(&id)).map(|c| c.engine).unwrap_or(EngineId::LlamaCpp)
            };
        }
        needs = o.iter().map(|c| c.engine).filter(|id| !ready.contains(id)).collect();
        order = o;
    }
    launch.engine = chosen;
    let report = match lib_args.adapter_for(launch.engine) {
        Ok(a) => {
            // a saved draft model is looked up only when this engine reads one: the same profile fits on a native engine without it
            let side = a.dynamic().side_inputs();
            launch.options.draft_model = modelmeta::resolve_draft_with(
                &lib, launch.draft.as_deref(), side, &launch.model_path, launch.options.tuning.drafting,
            )
            .map_err(err)?;
            if launch.options.tuning.drafting == Some(plinth_engines::Drafting::Off) {
                launch.options.mtp = false;
            }
            match model {
                Ok(m) => fit::check(&*a.dynamic(), &m, &launch.options, launch.preset, &hw),
                Err(e) => refused(launch.engine, Code::EstimateUnavailable, e.to_string()),
            }
        }
        Err(e) => refused(launch.engine, Code::EngineUnavailable, e.to_string()),
    };
    let needs_fn = |id: EngineId| needs.contains(&id);
    if out::json() {
        out::print_json(json!({
            "report": report, "profile": launch.profile, "fits": report.fits,
            "engine": launch.engine.as_str(), "engine_asked": asked.map(|e| e.as_str()),
            "engine_order": order_json(&order, if order.is_empty() { None } else { Some(&needs_fn) }),
        }))?;
    } else {
        if !order.is_empty() {
            println!(
                "Engine {} ({}{}; {})",
                launch.engine.label(),
                order.iter().find(|c| c.engine == launch.engine).map(crate::engines::reason_inline).unwrap_or_default(),
                if needs_fn(launch.engine) { "needs preparation first" } else { "ready now" },
                if asked.is_some() {
                    "asked for this question only; nothing was saved"
                } else if launch.profile.is_some() {
                    "the saved profile's engine"
                } else {
                    "the engine a request would use"
                }
            );
            println!("  order: {}", order_line(&order, Some(&needs_fn)));
        }
        println!("{}", report.message);
        if let Some(c) = &report.code {
            println!("  code: {c}");
        }
        if report.estimated {
            let free = |v: Option<u64>| v.map_or("unknown".to_string(), gb);
            println!("  estimate: {} video memory (free {}) and {} RAM (free {})", gb(report.need_vram_bytes), free(report.free_vram_bytes), gb(report.need_ram_bytes), free(report.free_ram_bytes));
            if let Some(o) = &report.offload {
                println!("  {o}");
            }
        }
        for x in &report.extras {
            println!("  + {}: weights {}, cache {}", x.label, gb(x.weights_bytes), gb(x.kv_bytes));
        }
        for n in &report.notes {
            println!("  note: {n}");
        }
    }
    Ok(if report.fits { exit::OK } else { exit::CHECK_FAILED })
}

// ---------------------------------------------------------------- the order a start uses

/// The recommendation order for a model on this PC ([`plinth_engines::recommend`]), and the engines a start would use *now*:
/// those whose plan has nothing left to convert and no files missing. The same two things the gateway's auto-load applies, so
/// `models fit` answers for the engine a request would really start.
fn order_for(lib: &LibraryArgs, model: &ModelFiles, hw: &HardwareFacts, opts: &LaunchOptions) -> (Vec<EngineChoice>, Vec<EngineId>) {
    let of = |id: EngineId| lib.adapter_for(id).ok().map(|a| a.dynamic());
    let order = recommend::engine_order_with(hw, model, &of);
    let ready = recommend::startable_now(&order, model, opts, hw, &of);
    (order, ready)
}

// ---------------------------------------------------------------- autoload settings

#[derive(Subcommand)]
pub enum AutoloadCommand {
    /// The saved auto-load settings.
    Show {
        #[command(flatten)]
        lib: LibraryArgs,
    },
    /// Change them (takes effect the next time `plinth serve` starts; a running one uses POST /plinth/v1/autoload).
    Set {
        #[command(flatten)]
        lib: LibraryArgs,
        #[arg(long)]
        timeout_secs: Option<u64>,
        #[arg(long)]
        idle_unload_minutes: Option<u32>,
        #[arg(long)]
        allow_remote: Option<bool>,
        /// Let a request stop the running model and load the one it names, when no other request is in flight.
        #[arg(long)]
        switch_models: Option<bool>,
    },
}

pub fn autoload(cmd: AutoloadCommand) -> Res<u8> {
    // the text mode has always printed the settings file as JSON; with --json it also carries the CLI's "schema"
    let show = |c: &AutoLoadConfig| -> Res<()> {
        if out::json() {
            out::print_json(serde_json::to_value(c)?)
        } else {
            println!("{}", serde_json::to_string_pretty(c)?);
            Ok(())
        }
    };
    match cmd {
        AutoloadCommand::Show { lib } => {
            show(&AutoLoadConfig::load(&lib.library()?))?;
            Ok(exit::OK)
        }
        AutoloadCommand::Set { lib, timeout_secs, idle_unload_minutes, allow_remote, switch_models } => {
            let lib = lib.library()?;
            let mut c = AutoLoadConfig::load(&lib);
            if let Some(v) = timeout_secs {
                c.timeout_secs = v;
            }
            if let Some(v) = idle_unload_minutes {
                c.idle_unload_minutes = v;
            }
            if let Some(v) = allow_remote {
                c.allow_remote = v;
            }
            if let Some(v) = switch_models {
                c.switch_on_request = v;
            }
            c.validate()?;
            c.save(&lib)?;
            show(&c)?;
            Ok(exit::OK)
        }
    }
}

// ---------------------------------------------------------------- bench

#[derive(Subcommand)]
pub enum BenchCommand {
    /// Run the speed test on the model a running gateway serves: 512 and 2048 prompt tokens, 128 generated, temperature 0.
    /// Takes about a minute; exit 0 when it completed, 1 when it did not.
    #[command(after_long_help = "Example:\n  plinth bench run --url http://127.0.0.1:17870 --json")]
    Run {
        /// Gateway base address. Default: the gateway port in the shared settings.json (17870 unless changed in the desktop app).
        #[arg(long)]
        url: Option<String>,
        /// Accepted and ignored. This command only talks to a gateway on this PC and proves itself with the local management token of
        /// your Windows user; a management key is never sent to a local address. Kept so that scripts that set it (or
        /// PLINTH_MANAGEMENT_KEY) keep working.
        #[arg(long, env = "PLINTH_MANAGEMENT_KEY", hide_env_values = true)]
        #[allow(dead_code)]
        key: Option<String>,
    },
    /// Stored results of earlier runs, newest first.
    Results {
        #[command(flatten)]
        lib: LibraryArgs,
        /// Only this model file name.
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        engine: Option<String>,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
}

fn fmt1(v: Option<f64>) -> String {
    v.map_or("-".into(), |v| format!("{v:.1}"))
}

fn print_result(r: &BenchResult) {
    println!("Speed test #{} {} on {} ({} {})", r.id, r.status, r.alias, r.engine, r.preset);
    if let Some(e) = &r.error {
        println!("  error: {e}");
    }
    println!("  {:>14} {:>10} {:>10} {:>12} {:>12} {:>9}", "prompt tokens", "generated", "TTFT ms", "prefill t/s", "decode t/s", "source");
    for c in &r.cases {
        match &c.error {
            Some(e) => println!("  {:>14} skipped: {e}", c.target_prompt_tokens),
            None => println!("  {:>14} {:>10} {:>10} {:>12} {:>12} {:>9}", c.prompt_tokens, c.generated_tokens, fmt1(c.ttft_ms), fmt1(c.prefill_tps), fmt1(c.decode_tps), c.speed_source),
        }
    }
    println!("  summary: prefill {} t/s, decode {} t/s, time to first token {} ms", fmt1(r.summary.prefill_tps), fmt1(r.summary.decode_tps), fmt1(r.summary.ttft_ms));
    for n in &r.notes {
        println!("  note: {n}");
    }
}

pub fn bench_cmd(cmd: BenchCommand) -> Res<u8> {
    match cmd {
        BenchCommand::Results { lib, model, engine, limit } => {
            let rows = bench::read_results(&lib.library()?, model.as_deref(), engine.as_deref(), limit);
            if out::json() {
                out::print_json(json!({ "results": rows }))?;
            } else if rows.is_empty() {
                println!("No stored speed test results.");
            } else {
                for r in &rows {
                    print_result(r);
                }
            }
            Ok(exit::OK)
        }
        BenchCommand::Run { url, key: _ } => runtime()?.block_on(bench_run(url)),
    }
}

async fn bench_run(url: Option<String>) -> Res<u8> {
    // a clean address of this PC only; every request proves itself with the local token, and no key is sent
    let url = crate::instance::local_base(&url.unwrap_or_else(plinth_runtime::settings::default_gateway_url))?;
    let as_json = out::json();
    let c = crate::instance::client(Duration::from_secs(30))?;
    // every request carries a proof (the token itself is never sent), and none carries a key
    let empty = json!({});
    let write = |route: &str| crate::instance::send_signed(&c, &url, reqwest::Method::POST, format!("/plinth/v1/{route}"), Some(&empty));
    let r = write("bench").await.map_err(crate::instance::peer_error)?;
    let status = r.status();
    let body: Value = r.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        return Err(out::api_error(status.as_u16(), &body, "the gateway refused the speed test"));
    }
    let id = body.get("id").and_then(Value::as_u64);
    if !as_json {
        println!("Speed test started{}. Ctrl+C cancels it.", id.map(|i| format!(" (#{i})")).unwrap_or_default());
    }
    let mut last_step = String::new();
    let cancel = stop_signal();
    tokio::pin!(cancel);
    let mut cancelled = false;
    loop {
        tokio::select! {
            _ = &mut cancel, if !cancelled => {
                cancelled = true;
                let _ = write("bench/cancel").await;
                if !as_json { println!("Cancelling ..."); }
            }
            _ = tokio::time::sleep(Duration::from_millis(700)) => {}
        }
        let st: Value = crate::instance::read(&c, &url, "/plinth/v1/bench").await.map_err(crate::instance::peer_error)?.json().await?;
        if st.get("running").and_then(Value::as_bool).unwrap_or(false) {
            let step = st.pointer("/progress/step").and_then(Value::as_str).unwrap_or("").to_string();
            if step != last_step {
                let done = st.pointer("/progress/steps_done").and_then(Value::as_u64).unwrap_or(0);
                let total = st.pointer("/progress/steps_total").and_then(Value::as_u64).unwrap_or(0);
                if as_json {
                    out::event_err("progress", json!({ "step": step, "steps_done": done, "steps_total": total }));
                } else {
                    println!("  {step} ({done}/{total})");
                }
            }
            last_step = step;
            continue;
        }
        let Some(last) = st.get("last").filter(|v| !v.is_null()) else {
            return Err("the speed test ended without a result".into());
        };
        let res: BenchResult = serde_json::from_value(last.clone())?;
        if as_json {
            out::print_json(serde_json::to_value(&res)?)?;
        } else {
            print_result(&res);
        }
        return Ok(if res.status == "completed" { exit::OK } else { exit::ERROR });
    }
}

fn refused(engine: plinth_engines::EngineId, code: Code, detail: String) -> fit::FitReport {
    let mut r = fit::FitReport::refuse(engine, code, detail.clone());
    r.params.insert("detail".into(), detail.into());
    r
}
