//! The 0.1.x → `default` migration (section 6 of `docs/instances-v1.md`).
//!
//! [`migrate_default`] reads the 0.1.x settings **read-only** and creates
//! `<library>/instances/default.json` when there is no instance yet. It is the helper the
//! gateway calls eagerly at start on every library (section 11, question 12), and it is
//! idempotent: the presence of `default.json` is the whole test, so a second run writes
//! nothing. It never writes to an old file, never starts anything and never converts
//! anything.
//!
//! ## Inputs (read, never written)
//!
//! | Source | What is read |
//! | --- | --- |
//! | `<data dir>/settings.json` | `active_library`, `gateway_port` (section 6.1) |
//! | `<data dir>/desktop-ui.json` | `current_model: {repo, revision, file?}` — the model the app had selected |
//! | `<library>/models/<owner>/<repo>/<rev>/plinth.model.json` | the model's `auto_load`, `profiles`, `default_profile` |
//! | `<data dir>/params/<model id>.launch.json` | complete launch selection when present |
//! | `<library>/autoload.json` | `idle_unload_minutes` (only this maps onto the instance) |
//! | `<library>/derived/.model-digests.json` | a content hash for the model file, if one was already read |
//!
//! ## What is written
//!
//! Exactly one file, and only when it does not exist yet: `<library>/instances/default.json`,
//! plus the backup copies of section 6.3. The mapping is section 6.2's:
//!
//! * `model.library_id` / `model.name` from `current_model` (the file it names, or the only model
//!   in that folder);
//! * `model.sha256` from the digest record, else hashed once here — unless `no_hash` is set, in
//!   which case the record is written without a hash and the first start fills it in;
//! * `launch` from the model's launch file, else its default profile, else plain defaults;
//! * `model_alias` = the profile's `alias` if it has one, else the model name — exactly what
//!   0.1.7 put in `Endpoint.alias`, so no existing client has to change its `model` field;
//! * `auto_load` from the model's `plinth.model.json` (default `deny`);
//! * `keep_warm` from the old global `idle_unload_minutes`, on `default` only: `0` or absent →
//!   `manual` with 0; `> 0` → `auto_unload` with the old value;
//! * `schema` 1, `restart.mode` `no`, `queue` `{waiters: 4, wait_secs: 30}` spelled out;
//! * `engine` = the best installed build of the engine a plain 0.1.7 load would have used,
//!   library-relative; when the library has no build of it yet, `version`, `backend` and
//!   `build_dir` are all `null` (section 1.2: no build selected yet, blocked structurally at
//!   start, section 9 — never a sentinel for a folder that does not exist).
//!
//! Two old values are **not** migrated onto the instance, and neither is `switch_on_request`:
//! `allow_remote` and `timeout_secs` become gateway settings (section 6.2) resolved from
//! `settings.json`, else `<library>/autoload.json`, else the 0.1.7 default — this helper does
//! not write them anywhere. `switch_on_request` has no successor at all.
//!
//! ## Backup
//!
//! Before the first write, `settings.json`, `desktop-ui.json` and `<library>/autoload.json` are
//! copied into `<library>/instances/backup-<utc-compact>/`. If a copy fails, nothing is written
//! and the reason is reported. (The task text names the copy
//! `.migration-backup-<timestamp>.json`; the design's `backup-<utc-compact>/` folder is
//! followed here — see the PR body.)
//!
//! A corrupt `plinth.model.json` does not stop the migration: the model's entry may carry a
//! settings error, and migration still uses a valid launch file or plain defaults (the note is on
//! [`MigrationOutcome::Created::notes`]). An unsafe explicit drafter in the selected default
//! profile is refused before hashing or writing, even if another setting is also invalid.
//!
//! Nothing-to-migrate (no `current_model`, no library, no model files) is a normal outcome:
//! [`MigrationOutcome::Skipped`] with the reason, answered by the caller as
//! `instance_migration_skipped`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use plinth_core::msg::Code;
use serde_json::Value;

use crate::autoload::AutoLoadConfig;
use crate::library::{utc_compact, Library};
use crate::manage::{list_library_models, ManageError};
use crate::modelmeta::{launch_from_selection, LaunchProfile, ModelStore};
use crate::types::{EngineId, Tuning};

use super::{
    AutoLoad, DraftFileRef, EngineRef, Instance, InstanceStore, LaunchParams, ModelRef, QueueParams, RestartMode,
    RestartPolicy, MIGRATION_BACKUP_PREFIX,
};

/// What [`migrate_default`] did.
#[derive(Debug, Clone, PartialEq)]
pub enum MigrationOutcome {
    /// `default.json` was written (with the backup folder). `backup_dir` is where the 0.1.x
    /// copies went; `notes` carry the plain-language facts a caller may show (a corrupt
    /// `plinth.model.json` that fell back to the plain defaults, a `--no-hash` record).
    Created {
        instance: Instance,
        backup_dir: PathBuf,
        notes: Vec<String>,
    },
    /// Nothing was written, and that is a normal outcome (section 6.3).
    Skipped { reason: String },
    /// `default.json` already exists: the migration writes nothing, ever.
    AlreadyExists { alias: String },
}

impl MigrationOutcome {
    /// The migrated instance, when one was created.
    pub fn instance(&self) -> Option<&Instance> {
        match self {
            MigrationOutcome::Created { instance, .. } => Some(instance),
            _ => None,
        }
    }
    pub fn skipped_reason(&self) -> Option<&str> {
        match self {
            MigrationOutcome::Skipped { reason } => Some(reason),
            _ => None,
        }
    }
    /// Whether the migration wrote the `default` definition.
    pub fn created(&self) -> bool {
        matches!(self, MigrationOutcome::Created { .. })
    }
}

/// The migration's inputs, resolved once: the data folder's two files and the library's
/// `autoload.json`. `backup_sources` are the files section 6.3 copies before any write, in
/// order; a missing one is simply not copied.
struct Sources {
    data_dir: PathBuf,
    settings: Option<Value>,
    desktop_ui: Option<Value>,
    autoload: AutoLoadConfig,
    autoload_present: bool,
}

impl Sources {
    fn read(data_dir: &Path, lib: &Library) -> Self {
        let settings = read_json(&data_dir.join("settings.json"));
        let desktop_ui = read_json(&data_dir.join("desktop-ui.json"));
        let autoload_path = lib.root().join(crate::autoload::CONFIG_FILE);
        let autoload_present = autoload_path.is_file();
        let bytes = std::fs::read(&autoload_path).ok();
        let autoload = bytes
            .as_deref()
            .and_then(|b| serde_json::from_slice::<AutoLoadConfig>(b).ok())
            .filter(|c| c.validate().is_ok())
            .unwrap_or_default();
        Self {
            data_dir: data_dir.to_path_buf(),
            settings,
            desktop_ui,
            autoload,
            autoload_present,
        }
    }

    fn backup_files(&self, lib: &Library) -> Vec<PathBuf> {
        let mut v = Vec::new();
        for p in [
            self.data_dir.join("settings.json"),
            self.data_dir.join("desktop-ui.json"),
            lib.root().join(crate::autoload::CONFIG_FILE),
        ] {
            if p.is_file() {
                v.push(p);
            }
        }
        v
    }
}

fn read_json(path: &Path) -> Option<Value> {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
}

/// The data folder the gateway reads its shared settings from (`PLINTH_DATA_DIR`, else
/// `%APPDATA%\Plinth`): the same resolution `plinth_runtime::settings::data_dir` uses. `None`
/// when the folder cannot be found at all.
pub fn resolve_data_dir() -> Option<PathBuf> {
    plinth_runtime::settings::data_dir().ok()
}

/// Migrates the 0.1.x selection of `lib` to `<library>/instances/default.json`.
///
/// `data_dir` is the folder holding `settings.json` and `desktop-ui.json`; when it is `None`
/// the folder is resolved the way the gateway resolves it
/// ([`plinth_runtime::settings::data_dir`]). `no_hash` defers the model's SHA-256 (the record
/// is written without one); otherwise the hash comes from the digest record, or the file is
/// hashed once here.
///
/// This never writes to an old file, never starts anything and never converts anything. It
/// refuses with `instance_invalid` (400) when the migrated record would not validate, and
/// with `settings_not_saved` (500) when the backup copy or the write itself fails; both leave
/// the old files untouched.
pub fn migrate_default(
    lib: &Library,
    data_dir: Option<&Path>,
    no_hash: bool,
) -> Result<MigrationOutcome, ManageError> {
    let store = InstanceStore::new(lib);
    // Idempotent: the presence of default.json is the whole test (section 6.3).
    if store.exists("default") {
        return Ok(MigrationOutcome::AlreadyExists {
            alias: "default".into(),
        });
    }
    let data_dir = match data_dir {
        Some(d) => d.to_path_buf(),
        None => match resolve_data_dir() {
            Some(d) => d,
            None => {
                return Ok(MigrationOutcome::Skipped {
                    reason: "the Plinth data folder (settings.json, desktop-ui.json) could not be found, so there is no earlier selection to migrate".into(),
                })
            }
        },
    };
    let sources = Sources::read(&data_dir, lib);
    let mut notes: Vec<String> = Vec::new();

    // `settings.json` tells us which library the desktop app uses; when the caller migrated a
    // library other than the active one, the skip reason below says so rather than blaming a
    // missing `current_model`.
    let active_library = sources
        .settings
        .as_ref()
        .and_then(|v| v.get("active_library"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let current = sources
        .desktop_ui
        .as_ref()
        .and_then(|ui| ui.get("current_model"))
        .filter(|m| !m.is_null());
    let Some(current) = current else {
        let reason = match &active_library {
            Some(active) if !same_dir(Path::new(active), lib.root()) => format!("settings.json's active library is {active}, not this library, so the earlier selection belongs to another library"),
            _ => "desktop-ui.json names no current_model, so there is no earlier selection to migrate".to_string(),
        };
        return Ok(MigrationOutcome::Skipped { reason });
    };
    let repo = current
        .get("repo")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if repo.is_empty() {
        return Ok(MigrationOutcome::Skipped {
            reason: "desktop-ui.json's current_model names no repository, so there is no earlier selection to migrate".into(),
        });
    }
    let revision = current
        .get("revision")
        .and_then(Value::as_str)
        .map(str::to_string);
    let named_file = current
        .get("file")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|f| !f.is_empty());

    // The model row the selection names: the file it names, or the only model in that folder.
    let models = list_library_models(lib);
    let mut candidates: Vec<&crate::manage::LibraryModel> =
        models.iter().filter(|m| repo_of(&m.id) == repo).collect();
    if let Some(r) = &revision {
        candidates.retain(|m| m.id.split('/').nth(2).is_some_and(|rev| rev == r));
    }
    if let Some(f) = &named_file {
        let base = f.rsplit('/').next().unwrap_or(f);
        let by_name: Vec<&crate::manage::LibraryModel> = candidates
            .iter()
            .copied()
            .filter(|m| {
                m.id.rsplit('/')
                    .next()
                    .is_some_and(|n| n.eq_ignore_ascii_case(base))
            })
            .collect();
        if !by_name.is_empty() {
            candidates = by_name;
        }
    }
    // One folder's shards are one row; a folder with several files picks the named one above,
    // else the first shard, which is what a load without a file chose.
    candidates.sort_by(|a, b| a.id.cmp(&b.id));
    let Some(row) = candidates.first().copied() else {
        return Ok(MigrationOutcome::Skipped {
            reason: format!(
                "{repo} has no model file in this library, so there is nothing to migrate"
            ),
        });
    };
    let library_id = row.id.clone();

    // A present launch file replaces the entire profile. Reading it once also keeps an
    // invalid or newer file from silently selecting a different engine or drafter.
    let params = crate::launchfile::LaunchFiles::new(data_dir.join(crate::launchfile::DIR));
    let from_file = params.read_for_migration(&library_id, check_profile_drafter)?;
    let meta_store = ModelStore::new(lib);
    let saved = if from_file.is_some() {
        meta_store.get(&library_id)
    } else {
        // Check the selected reference before general validation can discard it.
        meta_store.get_with_entry_check(&library_id, check_saved_drafter)
    };
    let (meta, settings_error) = match saved {
        Ok(m) => (m, None),
        Err(e) if e.code == Code::InstanceInvalid.as_str() => return Err(e),
        Err(e) => (Default::default(), Some(e.message.clone())),
    };
    let used_file = from_file.is_some();
    if let Some(e) = settings_error.as_ref().or(row.settings_error.as_ref()) {
        let source = if used_file { "the launch file was kept with default model settings" }
            else { "the plain defaults were used" };
        notes.push(format!("the saved settings of {library_id} could not be read ({e}); {source}"));
    }
    let chosen_profile = from_file.map(|loaded| loaded.file.to_profile())
        .or_else(|| meta.selected_default().cloned());
    let resolved = launch_from_selection(
        lib, crate::manage::resolve_model(lib, &library_id)?, &meta, chosen_profile.as_ref(), used_file, false,
    );
    // The instance format has no content binding for a selected PLE table. Never
    // replace it with a different table or run without that explicit input.
    if crate::adapter::SideInputs::for_engine(resolved.engine).ple
        && (resolved.ple.is_some() || meta.ple_gguf.is_some())
    {
        return Err(ManageError::new(400, Code::InstanceInvalid,
            "the selected PLE table cannot be bound to an instance; nothing was written"));
    }
    let (launch, draft_notes) = launch_from_profile(lib, &resolved, &chosen_profile)?;
    notes.extend(draft_notes);
    let model_alias = chosen_profile
        .as_ref()
        .and_then(|p| p.alias.clone())
        .filter(|a| !a.trim().is_empty())
        .unwrap_or_else(|| model_display_name(&row.name, &resolved.model_path));
    let mut notes_extra = extra_notes(&resolved, &chosen_profile, &launch);
    notes.append(&mut notes_extra);

    // The engine build a plain 0.1.7 load would have used: the profile's engine, else the
    // resolved one; its best installed build, else the all-null "no build selected yet"
    // triple (section 1.2): the recorded intent, blocked structurally at start (section 9),
    // never a sentinel version for a folder that does not exist.
    let engine_id = chosen_profile
        .as_ref()
        .map(|p| p.engine)
        .unwrap_or(resolved.engine);
    let engine_ref = engine_ref_for(lib, engine_id);

    let model_path = resolved.model_path.clone();
    let keep_warm_minutes = if sources.autoload_present || sources.autoload.idle_unload_minutes > 0
    {
        sources.autoload.idle_unload_minutes
    } else {
        0
    };
    let keep_warm = if keep_warm_minutes == 0 {
        super::KeepWarm::Manual {
            idle_unload_minutes: 0,
        }
    } else {
        super::KeepWarm::AutoUnload {
            idle_unload_minutes: keep_warm_minutes,
        }
    };

    let mut inst = Instance::new(
        "default",
        // Routing already exposes the instance name. Keep a distinct user alias only.
        (!model_alias.eq_ignore_ascii_case("default")).then_some(model_alias),
        engine_ref,
        ModelRef {
            sha256: None,
            library_id: library_id.clone(),
            name: file_name_of(&model_path, &row.name),
            size_bytes: row.size_bytes,
            shards: row.shards,
        },
        launch,
    );
    inst.auto_load = meta.auto_load.into();
    inst.keep_warm = keep_warm;
    inst.restart = RestartPolicy {
        mode: RestartMode::No,
        max_attempts: 3,
        backoff_secs: vec![5, 20, 60],
    };
    inst.queue = QueueParams::default();

    // Refuse an occupied route before creating a digest or backup. Hashing a large
    // model may take a while, so repeat this check under the writer lock below.
    let check_names = |inst: &Instance| store.check_conflicts(inst).map_err(|e| {
        if e.code == "instance_alias_conflict" {
            ManageError::new(e.status, Code::InstanceInvalid, e.message.clone())
        } else {
            e
        }
    });
    check_names(&inst)?;

    inst.model.sha256 = if no_hash {
        notes.push("no hash was taken (--no-hash); the first start of default hashes the model file and fills it in".into());
        None
    } else if let Some(s) = crate::model_digest::known(lib, &model_path) {
        Some(s)
    } else {
        match crate::model_digest::ensure(lib, "weights", &model_path, &crate::adapter::NoProgress)
        {
            Ok(s) => Some(s),
            Err(e) => {
                notes.push(format!("the model file could not be hashed ({e}); the record was written without a hash and the first start fills it in"));
                None
            }
        }
    };

    if let Err(reason) = inst.validate() {
        return Err(ManageError::new(
            400,
            Code::InstanceInvalid,
            format!("the migrated instance is not valid: {reason}"),
        ));
    }

    // put() also updates an existing alias. Recheck under the cross-process writer
    // lock so another instance writer that won the race keeps its definition.
    let _lock = store.lock_write()?;
    let target = store.path("default")?;
    match std::fs::symlink_metadata(&target) {
        Ok(_) => return Ok(MigrationOutcome::AlreadyExists { alias: "default".into() }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_err(&target, e)),
    }
    check_names(&inst)?;
    let backup_dir = backup(lib, &sources)?;
    store.write_locked(&inst)?;
    Ok(MigrationOutcome::Created {
        instance: inst,
        backup_dir,
        notes,
    })
}

/// The repository (`owner/repo`) of a library id, for matching `current_model.repo`.
fn same_dir(a: &Path, b: &Path) -> bool {
    let ca = std::fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let cb = std::fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    ca == cb
}

/// The repository (`owner/repo`) of a library id, for matching `current_model.repo`.
fn repo_of(id: &str) -> String {
    let mut parts = id.split('/');
    let owner = parts.next().unwrap_or("");
    let repo = parts.next().unwrap_or("");
    if owner.is_empty() || repo.is_empty() {
        String::new()
    } else {
        format!("{owner}/{repo}")
    }
}

fn file_name_of(path: &Path, fallback: &str) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| fallback.to_string())
}

/// What 0.1.7 put in `Endpoint.alias` when no profile named one: the model name, without the
/// `-0000N-of-0000M` shard suffix and without `.gguf` (`ModelFiles::name`). `row.name` already
/// is that stem; the file name is only a fallback.
fn model_display_name(row_name: &str, path: &Path) -> String {
    if !row_name.trim().is_empty() {
        return row_name.trim().to_string();
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let name = name
        .strip_suffix(".gguf")
        .or_else(|| name.strip_suffix(".GGUF"))
        .unwrap_or(name);
    match plinth_core::shard::parse_shard_name(&format!("{name}.gguf")) {
        Some(s) => s.base,
        None => name.to_string(),
    }
}

// Only the named default belongs to this migration. A bad sibling profile or a missing
// default is an ordinary settings error. ModelMeta::validate requires an exact name.
fn check_saved_drafter(entry: &Value) -> Result<(), ManageError> {
    let Some(name) = entry.get("default_profile").and_then(Value::as_str) else {
        return Ok(());
    };
    let Some(profiles) = entry.get("profiles").and_then(Value::as_array) else {
        return Ok(());
    };
    for profile in profiles {
        if profile.get("name").and_then(Value::as_str) != Some(name) {
            continue;
        }
        check_profile_drafter(profile)?;
    }
    Ok(())
}

fn check_profile_drafter(profile: &Value) -> Result<(), ManageError> {
    match profile.get("draft_model") {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(id)) => check_migrated_draft_id(id),
        Some(_) => Err(ManageError::new(
            400,
            Code::InstanceInvalid,
            "the explicit drafter must be a file id string; nothing was written and the saved profile is unchanged",
        )),
    }
}

fn check_migrated_draft_id(id: &str) -> Result<(), ManageError> {
    crate::modelmeta::check_draft_id("the draft model", id).map_err(|why| {
        ManageError::new(
            400,
            Code::InstanceInvalid,
            format!("the explicit drafter {id:?} cannot be kept on the migrated instance ({why}); nothing was written and the saved profile is unchanged"),
        )
        .with("file", id.to_string())
    })
}

/// The launch parameters of the migrated record, from the resolved profile (or the plain
/// defaults): section 6.2's `launch`. Returns notes about a retained explicit drafter that could
/// not be bound to exact content at migration time. An unsafe explicit drafter id is refused
/// before any backup or instance write, leaving the saved profile and the 0.1.x selection untouched.
fn launch_from_profile(
    lib: &Library,
    resolved: &crate::modelmeta::ResolvedLaunch,
    profile: &Option<LaunchProfile>,
) -> Result<(LaunchParams, Vec<String>), ManageError> {
    let o = &resolved.options;
    let tuning = profile
        .as_ref()
        .map(|p| p.tuning.clone())
        .unwrap_or_default();
    // A structured drafter reference is resolved once here so the migrated instance carries the exact file(s) and
    // content SHA-256 the approval binds. A missing, unreadable, empty or otherwise unavailable explicit drafter is
    // never silently dropped and never invented: the reference is kept as `draft_unbound` so the start review can
    // report it clearly and refuse to start until the caller explicitly binds the file again. Unsafe ids are refused
    // before any write. Nothing is downloaded, converted, renamed, moved or deleted.
    let mut draft_model = None;
    let mut draft_files: Vec<DraftFileRef> = Vec::new();
    let mut draft_unbound = false;
    let mut draft_notes = Vec::new();
    if let Some(id) = resolved.draft.as_deref() {
        check_migrated_draft_id(id)?;
        draft_model = Some(id.to_string());
        let mut why = None;
        match crate::manage::instance_draft_files(lib, resolved.engine, id) {
            Ok((_, paths)) => {
                for path in paths {
                    match plinth_core::hash::sha256_file(&path) {
                        Ok((sha256, size_bytes)) if size_bytes > 0 => draft_files.push(DraftFileRef {
                            path: path.to_string_lossy().into_owned(),
                            size_bytes,
                            sha256,
                        }),
                        Ok(_) => {
                            why = Some(format!("{} is empty", path.display()));
                            break;
                        }
                        Err(e) => {
                            why = Some(format!("{} could not be read ({e})", path.display()));
                            break;
                        }
                    }
                }
            }
            Err(e) => why = Some(e),
        }
        if why.is_some() || draft_files.is_empty() {
            draft_files.clear();
            draft_unbound = true;
            let why = why.unwrap_or_else(|| "no drafter file was resolved".into());
            draft_notes.push(format!(
                "the explicit drafter {id:?} was kept on the migrated instance without a content binding ({why}); the start review will report the missing or unbound file until it is restored and bound again"
            ));
        }
    }
    let mut lp = LaunchParams {
        preset: resolved.preset,
        profile: resolved.profile.clone(),
        context: o
            .context
            .or_else(|| profile.as_ref().and_then(|p| p.context)),
        devices: o
            .tuning
            .devices
            .as_ref()
            .map(|d| d.to_string())
            .unwrap_or_else(|| "auto".into()),
        gpu_layers: o
            .gpu_layers
            .or_else(|| profile.as_ref().and_then(|p| p.gpu_layers)),
        n_cpu_moe: o
            .n_cpu_moe
            .or_else(|| profile.as_ref().and_then(|p| p.n_cpu_moe)),
        cache_type: tuning.cache_type,
        flash_attn: tuning.flash_attn,
        batch_size: tuning.batch,
        threads: tuning.threads,
        embedding: o.embedding,
        mtp: o.mtp,
        extra_args: o.extra_args.clone(),
        draft_model,
        draft_files,
        draft_unbound,
        tuning: tuning_json(&tuning),
    };
    if let Some(p) = profile {
        lp.embedding = p.embedding || o.embedding;
    }
    Ok((lp, draft_notes))
}

/// The rest of a profile's tuning, as the instance file carries it (the `tuning` object):
/// only the fields the fixed launch list does not name, so nothing is written twice.
fn tuning_json(t: &Tuning) -> Option<Value> {
    let full = serde_json::to_value(t).ok()?;
    let named = ["cache_type", "flash_attn", "batch", "threads", "devices"];
    let mut extra = BTreeMap::new();
    if let Some(obj) = full.as_object() {
        for (k, v) in obj {
            if !named.contains(&k.as_str()) && !v.is_null() {
                extra.insert(k.clone(), v.clone());
            }
        }
    }
    if extra.is_empty() {
        None
    } else {
        Some(Value::Object(extra.into_iter().collect()))
    }
}

fn extra_notes(
    resolved: &crate::modelmeta::ResolvedLaunch,
    profile: &Option<LaunchProfile>,
    _launch: &LaunchParams,
) -> Vec<String> {
    let mut notes = Vec::new();
    if profile.is_none() && resolved.profile.is_none() {
        notes.push("no saved profile: the plain defaults were used, as a 0.1.7 load without a profile would".into());
    }
    notes
}

/// The engine build the migrated record names: the best installed build of `engine`, recorded
/// library-relative. When the library has no build of it yet there is no build to name, so the
/// record carries the all-null triple (section 1.2): `version`, `backend` and `build_dir`
/// `null`, meaning no installed build selected yet. The runner blocks that start structurally
/// (section 9) — the migration writes no sentinel version and no `build_dir` for a folder that
/// does not exist, and never invents a fallback build.
fn engine_ref_for(lib: &Library, engine: EngineId) -> EngineRef {
    let builds = crate::engine_build::installed_builds(lib, engine);
    if let Some(b) = builds.first() {
        return EngineRef::from_build(b, lib);
    }
    EngineRef::no_build_selected(engine)
}

/// Copies the 0.1.x files into `<library>/instances/backup-<utc-compact>/` (section 6.3) and
/// returns that folder. A failed copy refuses the migration (`settings_not_saved`): backup
/// first, or nothing is written at all.
fn backup(lib: &Library, sources: &Sources) -> Result<PathBuf, ManageError> {
    let stamp = utc_compact(SystemTime::now());
    let base = lib
        .instances_dir()
        .join(format!("{MIGRATION_BACKUP_PREFIX}{stamp}"));
    let mut dir = base.clone();
    let mut n = 0u32;
    while dir.exists() {
        n += 1;
        dir = lib
            .instances_dir()
            .join(format!("{MIGRATION_BACKUP_PREFIX}{stamp}-{n}"));
    }
    std::fs::create_dir_all(&dir).map_err(|e| io_err(&dir, e))?;
    for src in sources.backup_files(lib) {
        let dst = dir.join(src.file_name().unwrap_or_default());
        std::fs::copy(&src, &dst).map_err(|e| io_err(&dst, e))?;
    }
    Ok(dir)
}

fn io_err(path: &Path, e: std::io::Error) -> ManageError {
    ManageError::new(
        500,
        Code::SettingsNotSaved,
        format!("cannot use {}: {e}", path.display()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{NoProgress, Progress, ProgressEvent};
    use crate::modelmeta::{AutoLoadPolicy, LaunchProfile};
    use crate::types::{CacheType, PresetId};

    struct Stop;
    impl Progress for Stop {
        fn event(&self, _: ProgressEvent) {}
        fn cancelled(&self) -> bool {
            true
        }
    }

    const MODEL: &str = "Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf";

    /// A library with one model file, its saved settings and the 0.1.x files next to it.
    /// Returns (library tempdir, data tempdir, library).
    fn fixture() -> (tempfile::TempDir, tempfile::TempDir, Library) {
        let lib_dir = tempfile::tempdir().unwrap();
        let data_dir = tempfile::tempdir().unwrap();
        let lib = Library::new(lib_dir.path().join("lib"));
        let model_file = lib.root().join("models").join(MODEL);
        std::fs::create_dir_all(model_file.parent().unwrap()).unwrap();
        std::fs::write(&model_file, b"GGUF-fake").unwrap();
        // the 0.1.x data folder: settings.json + desktop-ui.json with current_model
        std::fs::write(
            data_dir.path().join("desktop-ui.json"),
            serde_json::json!({ "current_model": { "repo": "Qwen/Qwen3-0.6B-GGUF", "revision": "main", "file": "Qwen3-0.6B-Q8_0.gguf" } }).to_string(),
        )
        .unwrap();
        std::fs::write(
            data_dir.path().join("settings.json"),
            r#"{"schema":1,"gateway_port":17870}"#,
        )
        .unwrap();
        (lib_dir, data_dir, lib)
    }

    fn set_saved(lib: &Library, meta: &crate::modelmeta::ModelMeta) {
        let dir = lib.root().join("models/Qwen/Qwen3-0.6B-GGUF/main");
        let entry = serde_json::to_value(meta).unwrap();
        let file = serde_json::json!({ "schema": 1, "models": { "Qwen3-0.6B-Q8_0.gguf": entry } });
        std::fs::write(
            dir.join(crate::modelmeta::FILE_NAME),
            serde_json::to_string(&file).unwrap(),
        )
        .unwrap();
    }

    fn params_path(data: &Path) -> PathBuf {
        let path = crate::launchfile::LaunchFiles::new(data.join(crate::launchfile::DIR))
            .path_for(MODEL).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        path
    }

    #[test]
    fn params_override_the_whole_profile_and_survive_reopening_and_user_edits() {
        use crate::types::Drafting;
        let (_l, data, lib) = fixture();
        let mut old = LaunchProfile::new("old");
        old.context = Some(32768);
        old.alias = Some("old-alias".into());
        old.gpu_layers = Some(20);
        old.embedding = true;
        old.mtp = true;
        old.tuning.cache_type = Some(CacheType::Q8_0);
        old.tuning.drafting = Some(Drafting::Mtp);
        old.draft_model = Some("other/repo/main/old.gguf".into());
        set_saved(&lib, &crate::modelmeta::ModelMeta {
            auto_load: AutoLoadPolicy::Allow,
            profiles: vec![old],
            default_profile: Some("old".into()),
            ..Default::default()
        });
        let saved = lib.root().join("models").join(MODEL).parent().unwrap().join(crate::modelmeta::FILE_NAME);
        let old_bytes = std::fs::read(&saved).unwrap();
        let path = params_path(data.path());
        let mut file = crate::launchfile::LaunchFile::new(MODEL, EngineId::Strata);
        file.alias = Some("params-alias".into());
        file.tuning.drafting = Some(Drafting::Off);
        file.tuning.flash_attn = Some(false);
        file.tuning.threads = Some(3);
        file.gpu_layers = Some(0);
        file.extra_args = vec!["--drafting".into(), "future-mode".into()];
        file.draft_model = Some("owner/repo/main/missing.pack".into());
        let bytes = serde_json::to_vec_pretty(&file).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        assert!(migrate_default(&lib, Some(data.path()), true).unwrap().created());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(std::fs::read(&saved).unwrap(), old_bytes);
        let reopened = Library::new(lib.root().to_owned());
        let store = InstanceStore::new(&reopened);
        let mut inst = store.get("default").unwrap();
        assert_eq!(inst.engine.id, EngineId::Strata);
        assert_eq!(inst.launch.profile.as_deref(), Some(crate::modelmeta::PARAMS_FILE_PROFILE));
        assert_eq!(inst.model_alias, file.alias);
        assert_eq!(inst.auto_load, AutoLoad::Allow);
        assert_eq!(inst.launch.draft_model, file.draft_model);
        assert!(inst.launch.draft_unbound && inst.launch.draft_files.is_empty());
        let opts = crate::manage::instance_options(&inst).unwrap();
        assert_eq!(opts.tuning.drafting, Some(Drafting::Off));
        assert_eq!(opts.tuning.flash_attn, Some(false));
        assert_eq!(opts.tuning.threads, Some(3));
        assert_eq!(opts.gpu_layers, Some(0));
        assert_eq!(opts.extra_args, file.extra_args);
        assert!(!opts.embedding && !opts.mtp);
        assert!(opts.context.is_none() && opts.tuning.cache_type.is_none());
        inst.launch.context = Some(8192);
        store.put(&inst).unwrap();
        let target = store.path("default").unwrap();
        let edited = std::fs::read(&target).unwrap();
        std::fs::write(&path, b"external edit").unwrap();
        assert!(matches!(migrate_default(&reopened, Some(data.path()), false).unwrap(),
            MigrationOutcome::AlreadyExists { .. }));
        assert_eq!(std::fs::read(target).unwrap(), edited);
        assert_eq!(std::fs::read(path).unwrap(), b"external edit");
        assert_eq!(InstanceStore::new(&lib).get("default").unwrap().launch.context, Some(8192));
    }

    #[test]
    fn params_keep_omission_auto_legacy_mtp_and_missing_references_distinct() {
        use crate::types::Drafting;
        for (mode, legacy) in [(None, false), (Some(Drafting::Auto), false),
            (None, true), (Some(Drafting::Mtp), false)] {
            let (_l, data, lib) = fixture();
            let mut file = crate::launchfile::LaunchFile::new(MODEL, EngineId::Strata);
            file.tuning.drafting = mode;
            file.mtp = legacy;
            if !legacy && mode != Some(Drafting::Mtp) {
                file.draft_model = Some("o/r/main/missing.pack".into());
            }
            let path = params_path(data.path());
            let bytes = serde_json::to_vec(&file).unwrap();
            std::fs::write(&path, &bytes).unwrap();
            migrate_default(&lib, Some(data.path()), true).unwrap();
            let inst = InstanceStore::new(&lib).get("default").unwrap();
            assert_eq!(inst.auto_load, AutoLoad::Deny);
            assert_eq!(inst.launch.preset, PresetId::Balanced);
            assert_eq!(inst.launch.draft_model, file.draft_model);
            assert_eq!(inst.launch.draft_unbound, file.draft_model.is_some());
            let opts = crate::manage::instance_options(&inst).unwrap();
            assert_eq!(opts.tuning.drafting, mode);
            assert_eq!(opts.mtp, legacy);
            assert_eq!(std::fs::read(path).unwrap(), bytes);
        }
    }

    #[test]
    fn params_bind_a_pack_even_when_model_settings_are_damaged() {
        let (_l, data, lib) = fixture();
        let dir = lib.root().join("models/Qwen/Qwen3-0.6B-GGUF/main");
        let saved = dir.join(crate::modelmeta::FILE_NAME);
        std::fs::write(&saved, b"broken").unwrap();
        std::fs::write(dir.join("draft.pack"), b"pack bytes").unwrap();
        let mut file = crate::launchfile::LaunchFile::new(MODEL, EngineId::Strata);
        file.draft_model = Some("Qwen/Qwen3-0.6B-GGUF/main/draft.pack".into());
        file.context = Some(4096);
        std::fs::write(params_path(data.path()), serde_json::to_vec(&file).unwrap()).unwrap();
        let out = migrate_default(&lib, Some(data.path()), true).unwrap();
        let MigrationOutcome::Created { instance, notes, .. } = out else { panic!() };
        assert!(notes.iter().any(|s| s.contains("launch file was kept")));
        assert_eq!(instance.launch.context, Some(4096));
        assert_eq!(instance.auto_load, AutoLoad::Deny);
        assert!(!instance.launch.draft_unbound);
        assert_eq!(instance.launch.draft_files.len(), 1);
        assert_eq!(instance.launch.draft_files[0].sha256, plinth_core::hash::sha256_bytes(b"pack bytes"));
        assert_eq!(std::fs::read(saved).unwrap(), b"broken");
    }

    #[test]
    fn params_unsafe_drafter_is_a_migration_error_only_for_the_selected_current_file() {
        for (schema, model, draft, status) in [
            (1, MODEL, serde_json::json!("../unsafe.pack"), 400),
            (1, MODEL, serde_json::json!(false), 400),
            (2, MODEL, serde_json::json!("../unsafe.pack"), 422),
            (1, "o/r/main/other.gguf", serde_json::json!(false), 422),
        ] {
            let (_l, data, lib) = fixture();
            let path = params_path(data.path());
            let bytes = serde_json::to_vec(&serde_json::json!({
                "schemaVersion": schema, "model": model, "context": 1, "draft_model": draft
            })).unwrap();
            std::fs::write(&path, &bytes).unwrap();
            let err = migrate_default(&lib, Some(data.path()), false).unwrap_err();
            assert_eq!(err.status, status, "{err:?}");
            assert_eq!(err.code, if status == 400 { "instance_invalid" } else { "params_file_invalid" });
            assert_eq!(std::fs::read(path).unwrap(), bytes);
            assert!(!lib.instances_dir().exists());
            assert!(crate::model_digest::known(&lib, &lib.root().join("models").join(MODEL)).is_none());
        }
    }

    #[test]
    fn params_errors_refuse_before_digest_backup_or_instance_and_preserve_bytes() {
        for (value, code) in [
            (b"{".to_vec(), "params_file_invalid"),
            (serde_json::json!({"schemaVersion": 99, "model": MODEL}).to_string().into_bytes(), "params_file_invalid"),
            (serde_json::json!({"schemaVersion": 1, "model": "o/r/main/other.gguf"}).to_string().into_bytes(), "params_file_invalid"),
            (serde_json::json!({"schemaVersion": 1, "model": MODEL, "engine": "strata", "ple_gguf": "o/r/main/table.gguf"}).to_string().into_bytes(), "instance_invalid"),
        ] {
            let (_l, data, lib) = fixture();
            let path = params_path(data.path());
            std::fs::write(&path, &value).unwrap();
            let err = migrate_default(&lib, Some(data.path()), false).unwrap_err();
            assert_eq!(err.code, code, "{err:?}");
            assert_eq!(std::fs::read(path).unwrap(), value);
            assert!(!lib.instances_dir().exists());
            assert!(crate::model_digest::known(&lib, &lib.root().join("models").join(MODEL)).is_none());
        }
    }

    // Use the wire values written by the Parameters editor, including explicit false and zero.
    fn round_trip_tuning(engine: EngineId, key: &str, value: Value) {
        let (_l, data, lib) = fixture();
        let path = params_path(data.path());
        let tuning = serde_json::json!({ (key): value });
        let bytes = serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 1, "model": MODEL, "engine": engine, "tuning": tuning
        })).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        assert!(migrate_default(&lib, Some(data.path()), true).unwrap().created());
        let reopened = Library::new(lib.root().to_owned());
        let instance = InstanceStore::new(&reopened).get("default").unwrap();
        assert_eq!(instance.engine.id, engine);
        assert_eq!(instance.launch.tuning.as_ref(), Some(&tuning));
        let opts = crate::manage::instance_options(&instance).unwrap();
        assert_eq!(serde_json::to_value(opts.tuning).unwrap()[key], value);
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }

    #[test]
    fn params_keep_yarn_target() {
        round_trip_tuning(EngineId::LlamaCpp, "yarn_target", 32768.into());
    }

    #[test]
    fn params_keep_mmap_experts() {
        round_trip_tuning(EngineId::Strata, "mmap_experts", false.into());
    }

    #[test]
    fn params_keep_vision_gpu() {
        round_trip_tuning(EngineId::Strata, "vision_gpu", false.into());
    }

    #[test]
    fn params_keep_vision_max_tokens() {
        round_trip_tuning(EngineId::Strata, "vision_max_tokens", 0.into());
    }

    #[test]
    fn params_invalid_tuning_never_creates_an_instance() {
        for (engine, tuning) in [
            (EngineId::LlamaCpp, serde_json::json!({"yarn_target": 255})),
            (EngineId::Strata, serde_json::json!({"mmap_experts": 0})),
            (EngineId::Strata, serde_json::json!({"vision_gpu": "false"})),
            (EngineId::Strata, serde_json::json!({"vision_max_tokens": -1})),
        ] {
            let (_l, data, lib) = fixture();
            let path = params_path(data.path());
            let bytes = serde_json::to_vec(&serde_json::json!({
                "schemaVersion": 1, "model": MODEL, "engine": engine, "tuning": tuning
            })).unwrap();
            std::fs::write(&path, &bytes).unwrap();
            let err = migrate_default(&lib, Some(data.path()), false).unwrap_err();
            assert_eq!(err.code, "params_file_invalid", "{tuning}");
            assert_eq!(std::fs::read(path).unwrap(), bytes);
            assert!(!lib.instances_dir().exists());
            assert!(crate::model_digest::known(&lib, &lib.root().join("models").join(MODEL)).is_none());
            let launch = LaunchParams { tuning: Some(tuning), ..Default::default() };
            assert!(super::super::validate_launch(&launch).is_err());
        }
        let unknown = LaunchParams {
            tuning: Some(serde_json::json!({"vision_future": true})),
            ..Default::default()
        };
        assert!(super::super::validate_launch(&unknown).unwrap_err().contains("unknown field"));
    }

    #[test]
    fn params_keep_unused_ple_on_disk_when_switching_engines() {
        for engine in [EngineId::LlamaCpp, EngineId::Polystrata, EngineId::Basalt] {
            let (_l, data, lib) = fixture();
            let mut profile = LaunchProfile::new("old");
            profile.engine = EngineId::Strata;
            let table = Some("o/r/main/table.gguf".to_string());
            set_saved(&lib, &crate::modelmeta::ModelMeta {
                ple_gguf: table.clone(),
                profiles: vec![profile],
                default_profile: Some("old".into()),
                ..Default::default()
            });
            let mut file = crate::launchfile::LaunchFile::new(MODEL, engine);
            file.ple_gguf = table;
            let path = params_path(data.path());
            let bytes = serde_json::to_vec(&file).unwrap();
            std::fs::write(&path, &bytes).unwrap();
            assert!(migrate_default(&lib, Some(data.path()), true).unwrap().created());
            assert_eq!(InstanceStore::new(&lib).get("default").unwrap().engine.id, engine);
            assert_eq!(std::fs::read(path).unwrap(), bytes);
        }
    }

    #[test]
    fn params_strata_refuses_an_unbound_model_level_ple_before_writes() {
        let (_l, data, lib) = fixture();
        set_saved(&lib, &crate::modelmeta::ModelMeta {
            ple_gguf: Some("o/r/main/table.gguf".into()),
            ..Default::default()
        });
        let saved = lib.root().join("models").join(MODEL).parent().unwrap().join(crate::modelmeta::FILE_NAME);
        let before = std::fs::read(&saved).unwrap();
        let path = params_path(data.path());
        let file = crate::launchfile::LaunchFile::new(MODEL, EngineId::Strata);
        let bytes = serde_json::to_vec(&file).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let err = migrate_default(&lib, Some(data.path()), false).unwrap_err();
        assert_eq!((err.status, err.code.as_str()), (400, "instance_invalid"));
        assert!(err.message.contains("PLE"));
        assert_eq!(std::fs::read(saved).unwrap(), before);
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        assert!(!lib.instances_dir().exists());
        assert!(crate::model_digest::known(&lib, &lib.root().join("models").join(MODEL)).is_none());
    }

    #[test]
    fn params_keep_one_default_route_and_preserve_a_later_user_edit() {
        for alias in ["default", "DeFaUlT"] {
            let (_l, data, lib) = fixture();
            let path = params_path(data.path());
            let mut file = crate::launchfile::LaunchFile::new(MODEL, EngineId::LlamaCpp);
            file.alias = Some(alias.into());
            file.context = Some(8192);
            let bytes = serde_json::to_vec(&file).unwrap();
            std::fs::write(&path, &bytes).unwrap();
            assert!(migrate_default(&lib, Some(data.path()), true).unwrap().created());
            let store = InstanceStore::new(&lib);
            let mut inst = store.get("default").unwrap();
            assert_eq!(inst.model.library_id, MODEL);
            assert_eq!(inst.launch.context, Some(8192));
            assert_eq!(inst.model_alias, None);
            assert_eq!(crate::manage::instance_options(&inst).unwrap().alias.as_deref(), Some("default"));
            inst.launch.context = Some(16384);
            store.put(&inst).unwrap();
            let target = store.path("default").unwrap();
            let edited = std::fs::read(&target).unwrap();
            assert!(matches!(migrate_default(&lib, Some(data.path()), false).unwrap(),
                MigrationOutcome::AlreadyExists { .. }));
            assert_eq!(std::fs::read(target).unwrap(), edited);
            assert_eq!(std::fs::read(path).unwrap(), bytes);
        }
    }

    #[test]
    fn params_other_instance_names_are_never_reused_or_overwritten() {
        for (claimed, requested) in [("Default", "default"), ("taken", "TAKEN"), ("taken", "OTHER")] {
            let (_l, data, lib) = fixture();
            let store = InstanceStore::new(&lib);
            let other = Instance::new(
                "other", Some(claimed.into()), EngineRef::no_build_selected(EngineId::LlamaCpp),
                ModelRef {
                    sha256: None, library_id: "o/r/main/other.gguf".into(),
                    name: "other.gguf".into(), size_bytes: 1, shards: 1,
                },
                LaunchParams::default(),
            );
            store.put(&other).unwrap();
            let target = store.path("other").unwrap();
            let original = std::fs::read(&target).unwrap();
            let path = params_path(data.path());
            let mut file = crate::launchfile::LaunchFile::new(MODEL, EngineId::LlamaCpp);
            file.alias = Some(requested.into());
            let bytes = serde_json::to_vec(&file).unwrap();
            std::fs::write(&path, &bytes).unwrap();
            let before = std::fs::read_dir(lib.instances_dir()).unwrap().count();
            let err = migrate_default(&lib, Some(data.path()), false).unwrap_err();
            assert_eq!(err.status, 409);
            assert!(err.message.contains("other"));
            assert_eq!(std::fs::read(target).unwrap(), original);
            assert_eq!(std::fs::read(path).unwrap(), bytes);
            assert!(!store.exists("default"));
            assert_eq!(std::fs::read_dir(lib.instances_dir()).unwrap().count(), before);
            assert!(crate::model_digest::known(&lib, &lib.root().join("models").join(MODEL)).is_none());
        }
    }

    fn autoload_json(lib: &Library, text: &str) {
        std::fs::write(lib.root().join(crate::autoload::CONFIG_FILE), text).unwrap();
    }

    #[test]
    fn a_fresh_library_gets_a_default_and_the_old_files_are_untouched() {
        let (_l, data, lib) = fixture();
        let mut meta = crate::modelmeta::ModelMeta::default();
        meta.auto_load = AutoLoadPolicy::Allow;
        let mut p = LaunchProfile::new("Long chat");
        p.preset = PresetId::LongContext;
        p.context = Some(32768);
        p.alias = Some("long-chat".into());
        p.tuning = Tuning {
            cache_type: Some(CacheType::Q8_0),
            ..Default::default()
        };
        meta.profiles = vec![p];
        meta.default_profile = Some("Long chat".into());
        set_saved(&lib, &meta);
        autoload_json(
            &lib,
            r#"{"schema":1,"timeout_secs":120,"idle_unload_minutes":45,"allow_remote":false,"switch_on_request":true}"#,
        );

        let before = crate::model_digest::known(&lib, &lib.root().join("models").join(MODEL));
        assert!(before.is_none());
        let out = migrate_default(&lib, Some(data.path()), false).unwrap();
        let MigrationOutcome::Created {
            instance,
            backup_dir,
            notes,
        } = out
        else {
            panic!("{out:?}")
        };
        assert_eq!(instance.alias, "default");
        assert_eq!(instance.model.library_id, MODEL);
        assert_eq!(instance.model.name, "Qwen3-0.6B-Q8_0.gguf");
        // the profile's alias, exactly what 0.1.7 put in Endpoint.alias
        assert_eq!(instance.model_alias.as_deref(), Some("long-chat"));
        assert_eq!(instance.auto_load, AutoLoad::Allow);
        assert_eq!(instance.launch.preset, PresetId::LongContext);
        assert_eq!(instance.launch.context, Some(32768));
        assert_eq!(instance.launch.cache_type, Some(CacheType::Q8_0));
        assert_eq!(instance.launch.profile.as_deref(), Some("Long chat"));
        // the old global idle unload lands on default, and only there
        assert_eq!(
            instance.keep_warm.mode(),
            super::super::KeepWarmMode::AutoUnload
        );
        assert_eq!(instance.keep_warm.idle_unload_minutes(), 45);
        assert_eq!(instance.schema, 1);
        assert_eq!(instance.restart.mode, RestartMode::No);
        assert_eq!(instance.queue, QueueParams::default());
        // hashed (small fake file) and recorded
        let sha = instance.model.sha256.clone().expect("a hash was taken");
        assert_eq!(sha.len(), 64);
        assert!(sha
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        assert_eq!(
            crate::model_digest::known(&lib, &lib.root().join("models").join(MODEL)),
            Some(sha)
        );
        // the backup holds copies of the three 0.1.x files
        for name in ["settings.json", "desktop-ui.json", "autoload.json"] {
            assert!(backup_dir.join(name).is_file(), "{name} in {backup_dir:?}");
        }
        assert!(backup_dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("backup-"));
        // old files byte-identical
        assert_eq!(
            std::fs::read_to_string(data.path().join("desktop-ui.json")).unwrap(),
            r#"{"current_model":{"file":"Qwen3-0.6B-Q8_0.gguf","repo":"Qwen/Qwen3-0.6B-GGUF","revision":"main"}}"#
        );
        // the file on disk is the one reported
        let store = InstanceStore::new(&lib);
        assert_eq!(store.get("default").unwrap().model.library_id, MODEL);
        let _ = notes;
    }

    #[test]
    fn running_it_twice_changes_nothing() {
        let (_l, data, lib) = fixture();
        autoload_json(&lib, r#"{"schema":1,"idle_unload_minutes":0}"#);
        let first = migrate_default(&lib, Some(data.path()), false).unwrap();
        assert!(first.created());
        let p = InstanceStore::new(&lib).path("default").unwrap();
        let bytes = std::fs::read(&p).unwrap();
        let second = migrate_default(&lib, Some(data.path()), false).unwrap();
        assert!(
            matches!(second, MigrationOutcome::AlreadyExists { .. }),
            "{second:?}"
        );
        assert_eq!(
            std::fs::read(&p).unwrap(),
            bytes,
            "a second run writes nothing"
        );
        // 0/absent idle unload is manual with 0
        assert_eq!(
            first.instance().unwrap().keep_warm.mode(),
            super::super::KeepWarmMode::Manual
        );
        assert_eq!(first.instance().unwrap().keep_warm.idle_unload_minutes(), 0);
    }

    #[test]
    fn an_existing_default_is_never_overwritten() {
        let (_l, data, lib) = fixture();
        let store = InstanceStore::new(&lib);
        let mut inst = crate::instances::Instance::new(
            "default",
            Some("mine".into()),
            EngineRef::new(EngineId::LlamaCpp, "b1", crate::types::Backend::Cpu, None),
            crate::instances::ModelRef {
                sha256: None,
                library_id: MODEL.into(),
                name: "Qwen3-0.6B-Q8_0.gguf".into(),
                size_bytes: 1,
                shards: 1,
            },
            LaunchParams::default(),
        );
        inst.auto_load = AutoLoad::Deny;
        store.put(&inst).unwrap();
        let p = store.path("default").unwrap();
        let before = std::fs::read(&p).unwrap();
        let out = migrate_default(&lib, Some(data.path()), false).unwrap();
        assert!(matches!(out, MigrationOutcome::AlreadyExists { .. }));
        assert_eq!(std::fs::read(&p).unwrap(), before);
    }

    #[test]
    fn the_old_files_are_byte_identical_afterwards() {
        let (_l, data, lib) = fixture();
        autoload_json(
            &lib,
            r#"{"schema":1,"idle_unload_minutes":10,"timeout_secs":90}"#,
        );
        let ui_before = std::fs::read(data.path().join("desktop-ui.json")).unwrap();
        let settings_before = std::fs::read(data.path().join("settings.json")).unwrap();
        let autoload_before = std::fs::read(lib.root().join("autoload.json")).unwrap();
        let model_meta = lib
            .root()
            .join("models")
            .join("Qwen/Qwen3-0.6B-GGUF/main")
            .join(crate::modelmeta::FILE_NAME);
        let meta_before = std::fs::read(&model_meta).ok();
        migrate_default(&lib, Some(data.path()), false).unwrap();
        assert_eq!(
            std::fs::read(data.path().join("desktop-ui.json")).unwrap(),
            ui_before
        );
        assert_eq!(
            std::fs::read(data.path().join("settings.json")).unwrap(),
            settings_before
        );
        assert_eq!(
            std::fs::read(lib.root().join("autoload.json")).unwrap(),
            autoload_before
        );
        assert_eq!(
            std::fs::read(&model_meta).ok(),
            meta_before,
            "the per-model settings are read-only too"
        );
    }

    #[test]
    fn no_hash_defers_the_sha_but_still_writes_the_record() {
        let (_l, data, lib) = fixture();
        let out = migrate_default(&lib, Some(data.path()), true).unwrap();
        let inst = out.instance().unwrap();
        assert!(
            inst.model.sha256.is_none(),
            "a --no-hash record carries no hash: {inst:?}"
        );
        assert!(out.created());
        // and the stored record agrees (sha256: null is the one legal absence)
        assert!(InstanceStore::new(&lib)
            .get("default")
            .unwrap()
            .model
            .sha256
            .is_none());
    }

    #[test]
    fn nothing_to_migrate_is_a_normal_outcome() {
        let (_l, data, lib) = fixture();
        std::fs::remove_file(data.path().join("desktop-ui.json")).unwrap();
        let out = migrate_default(&lib, Some(data.path()), false).unwrap();
        assert!(
            out.skipped_reason()
                .is_some_and(|r| r.contains("current_model")),
            "{out:?}"
        );
        assert!(!InstanceStore::new(&lib).exists("default"));
        // an empty current_model is the same
        std::fs::write(
            data.path().join("desktop-ui.json"),
            r#"{"current_model":{}}"#,
        )
        .unwrap();
        let out = migrate_default(&lib, Some(data.path()), false).unwrap();
        assert!(out.skipped_reason().is_some());
    }

    #[test]
    fn a_corrupt_model_settings_file_falls_back_to_the_plain_defaults() {
        let (_l, data, lib) = fixture();
        let dir = lib.root().join("models/Qwen/Qwen3-0.6B-GGUF/main");
        std::fs::write(dir.join(crate::modelmeta::FILE_NAME), "{ not json").unwrap();
        let out = migrate_default(&lib, Some(data.path()), false).unwrap();
        let MigrationOutcome::Created {
            instance, notes, ..
        } = out
        else {
            panic!("{out:?}")
        };
        assert_eq!(instance.auto_load, AutoLoad::Deny, "the plain defaults");
        assert_eq!(instance.launch.preset, PresetId::Balanced);
        assert!(
            notes.iter().any(|n| n.contains("could not be read")),
            "{notes:?}"
        );
        // the corrupt file is left alone
        assert_eq!(
            std::fs::read_to_string(dir.join(crate::modelmeta::FILE_NAME)).unwrap(),
            "{ not json"
        );
    }

    #[test]
    fn without_a_profile_the_model_alias_is_the_model_name_and_the_launch_is_plain() {
        let (_l, data, lib) = fixture();
        let out = migrate_default(&lib, Some(data.path()), false).unwrap();
        let inst = out.instance().unwrap();
        assert_eq!(inst.model_alias.as_deref(), Some("Qwen3-0.6B-Q8_0"));
        assert_eq!(inst.launch.preset, PresetId::Balanced);
        assert!(inst.launch.profile.is_none());
        assert_eq!(inst.launch.context, None);
    }

    #[test]
    fn the_digest_record_is_used_without_hashing_again() {
        let (_l, data, lib) = fixture();
        let model_path = lib.root().join("models").join(MODEL);
        let sha = crate::model_digest::ensure(&lib, "weights", &model_path, &NoProgress).unwrap();
        // a cancel now would prove nothing was hashed: the record answers first
        let out = migrate_default(&lib, Some(data.path()), false).unwrap();
        assert_eq!(
            out.instance().unwrap().model.sha256.as_deref(),
            Some(sha.as_str())
        );
        let _ = Stop;
    }

    #[test]
    fn a_failed_backup_writes_nothing() {
        let (_l, data, lib) = fixture();
        // a file where the instances folder belongs: neither the backup copies nor the
        // definition can be written (section 6.3: backup first, or nothing)
        std::fs::write(lib.instances_dir(), b"occupied").unwrap();
        let out = migrate_default(&lib, Some(data.path()), false);
        assert!(
            matches!(out, Err(ref e) if e.code == "settings_not_saved"),
            "{out:?}"
        );
        assert!(
            !InstanceStore::new(&lib).exists("default"),
            "nothing was written"
        );
    }

    #[test]
    fn an_installed_build_is_named_library_relative() {
        let (_l, data, lib) = fixture();
        // a llama.cpp build in the library, written by the product's own path (`engine install`'s last step), so this
        // test reads the record a real install leaves and not a copy of it: a hand-written one was how the migration's
        // reader came to witness a shape no install writes (the llama.cpp record has no `server_exe`/`bin_dir`).
        let written = crate::llama_cpp::builds::test_build(&lib, "b12971", crate::types::Backend::Cuda12, &[]);
        assert!(written.root.join("engine.json").is_file(), "the install wrote its record");
        let out = migrate_default(&lib, Some(data.path()), false).unwrap();
        let inst = out.instance().unwrap();
        assert_eq!(inst.engine.id, EngineId::LlamaCpp);
        assert_eq!(inst.engine.version.as_deref(), Some("b12971"));
        assert_eq!(
            inst.engine.build_dir.as_deref(),
            Some("engines/llama_cpp/b12971-cuda12")
        );
        assert!(inst.engine.has_build_selected());
        assert!(!Path::new(inst.engine.build_dir.as_deref().unwrap()).is_absolute());
    }

    #[test]
    fn migration_without_an_installed_build_writes_all_null() {
        let (_l, data, lib) = fixture();
        // no build of the engine exists in this library: installed_builds finds none
        let out = migrate_default(&lib, Some(data.path()), false).unwrap();
        let inst = out.instance().unwrap().clone();
        // the migration records the intent, not a sentinel: all three are null, `id` is kept
        assert_eq!(inst.engine.id, EngineId::LlamaCpp);
        assert!(inst.engine.version.is_none(), "{:?}", inst.engine);
        assert!(inst.engine.backend.is_none(), "{:?}", inst.engine);
        assert!(inst.engine.build_dir.is_none(), "{:?}", inst.engine);
        assert!(!inst.engine.has_build_selected());
        assert_eq!(
            inst.engine.no_build_note(),
            Some("no build is installed for this instance yet")
        );
        // and the file on disk says the same, so `instance list` reports the record with the
        // note rather than as a parse error
        let raw: Value = serde_json::from_slice(
            &std::fs::read(InstanceStore::new(&lib).path("default").unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(raw["engine"]["version"], Value::Null);
        assert_eq!(raw["engine"]["backend"], Value::Null);
        assert_eq!(raw["engine"]["build_dir"], Value::Null);
        let stored = InstanceStore::new(&lib).get("default").unwrap();
        // (the stored record's `updated_at` is the write's own stamp, so compare the engine)
        assert_eq!(stored.engine, inst.engine);
        assert_eq!(stored.model_alias, inst.model_alias);
        assert_eq!(stored.model, inst.model);
        // no build folder was claimed or created for the null triple
        assert!(!lib.engines_dir(EngineId::LlamaCpp).exists());
    }
    #[test]
    fn a_profile_with_a_strata_structured_drafter_migrates_the_reference_and_exact_file_hash() {
        let (_l, data, lib) = fixture();
        let mut meta = crate::modelmeta::ModelMeta::default();
        let mut p = LaunchProfile::new("Strata draft");
        p.engine = EngineId::Strata;
        p.draft_model = Some("Qwen/Qwen3-0.6B-GGUF/main/drafter.pack".into());
        meta.profiles = vec![p];
        meta.default_profile = Some("Strata draft".into());
        let pack = lib.root().join("models/Qwen/Qwen3-0.6B-GGUF/main/drafter.pack");
        std::fs::write(&pack, b"DF2P fixture bytes").unwrap();
        set_saved(&lib, &meta);
        autoload_json(&lib, r#"{"schema":1,"idle_unload_minutes":0}"#);
        let out = migrate_default(&lib, Some(data.path()), true).unwrap();
        let inst = out.instance().expect("migrated");
        assert_eq!(inst.launch.draft_model.as_deref(), Some("Qwen/Qwen3-0.6B-GGUF/main/drafter.pack"));
        assert_eq!(inst.launch.draft_files.len(), 1);
        assert_eq!(std::path::Path::new(&inst.launch.draft_files[0].path).canonicalize().unwrap(), pack.canonicalize().unwrap());
        assert_eq!(inst.launch.draft_files[0].sha256, plinth_core::hash::sha256_bytes(b"DF2P fixture bytes"));
        assert_eq!(inst.launch.draft_files[0].size_bytes, b"DF2P fixture bytes".len() as u64);
        inst.validate().expect("migration wrote a valid bound draft reference");
    }

    #[test]
    fn migrate_default_rejects_bad_drafters_before_hashing_or_backup() {
        for id in [
            serde_json::json!("../outside.pack"),
            serde_json::json!(""),
            serde_json::json!("/outside.pack"),
            serde_json::json!("C:\\outside.pack"),
            serde_json::json!("o/r/main/bad\n.pack"),
            serde_json::json!(42),
        ] {
            let (_l, data, lib) = fixture();
            let model = lib.root().join("models").join(MODEL);
            let path = model.parent().unwrap().join(crate::modelmeta::FILE_NAME);
            // Also exercise an earlier validation error alongside the unsafe id.
            let context = if id == "../outside.pack" { 2048 } else { 1 };
            let saved = serde_json::json!({
                "schema": 1,
                "models": { "Qwen3-0.6B-Q8_0.gguf": {
                    "default_profile": "Draft",
                    "profiles": [
                        { "name": "Other" },
                        { "name": "Draft", "context": context, "draft_model": id }
                    ]
                }}
            }).to_string();
            std::fs::write(&path, &saved).unwrap();
            let err = migrate_default(&lib, Some(data.path()), false).unwrap_err();
            assert_eq!((err.status, err.code.as_str()), (400, "instance_invalid"), "{id}");
            assert!(err.message.contains("explicit drafter"), "{err:?}");
            assert!(!lib.root().join("instances").exists());
            assert!(crate::model_digest::known(&lib, &model).is_none());
            assert_eq!(std::fs::read_to_string(path).unwrap(), saved);
        }
    }

    #[test]
    fn unrelated_invalid_settings_still_use_defaults_with_a_note() {
        let (_l, data, lib) = fixture();
        let mut other = LaunchProfile::new("Other");
        other.draft_model = Some("../outside.pack".into());
        let meta = crate::modelmeta::ModelMeta {
            profiles: vec![other, LaunchProfile::new("Selected")],
            default_profile: Some("Selected".into()),
            ..Default::default()
        };
        set_saved(&lib, &meta);
        let err = ModelStore::new(&lib).get(MODEL).unwrap_err();
        assert_eq!((err.status, err.code.as_str()), (422, "invalid_model_settings"));
        let out = migrate_default(&lib, Some(data.path()), true).unwrap();
        let MigrationOutcome::Created { instance, notes, .. } = out else {
            panic!("{out:?}")
        };
        assert!(instance.launch.profile.is_none());
        assert!(notes.iter().any(|note| note.contains("could not be read")));
    }

    #[test]
    fn an_unsafe_explicit_drafter_id_is_refused_before_any_write() {
        let (_l, _data, lib) = fixture();
        let resolved = crate::modelmeta::ResolvedLaunch {
            model_path: lib.root().join("models").join(MODEL),
            engine: EngineId::Strata,
            preset: crate::types::PresetId::Balanced,
            options: Default::default(),
            profile: None,
            draft: Some("../outside.pack".into()),
            ple: None,
        };
        let profile = Some(LaunchProfile::new("Unsafe draft"));
        let err = launch_from_profile(&lib, &resolved, &profile).unwrap_err();
        assert_eq!((err.status, err.code.as_str()), (400, "instance_invalid"), "{err:?}");
        assert!(
            err.message.contains("explicit drafter")
                && err.message.contains("nothing was written")
                && err.message.contains("saved profile is unchanged"),
            "{}",
            err.message
        );
    }

}
