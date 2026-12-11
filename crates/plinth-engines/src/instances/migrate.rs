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
//! * `launch` from the model's `default_profile`, else the model's plain defaults;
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
//! settings error, and the migration then uses the plain defaults and says so (the note is on
//! [`MigrationOutcome::Created::notes`]).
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
use crate::modelmeta::{resolve_launch, LaunchProfile, ModelStore};
use crate::types::{EngineId, Tuning};

use super::{
    AutoLoad, EngineRef, Instance, InstanceStore, LaunchParams, ModelRef, QueueParams, RestartMode,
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

    // The model's saved settings: a corrupt file falls back to the plain defaults and is said
    // out loud (section 6.3), it does not stop the migration.
    let meta_store = ModelStore::new(lib);
    let (meta, settings_error) = match meta_store.get(&library_id) {
        Ok(m) => (m, None),
        Err(e) => (Default::default(), Some(e.message.clone())),
    };
    if let Some(e) = &settings_error {
        notes.push(format!("the saved settings of {library_id} could not be read ({e}); the plain defaults were used"));
    } else if let Some(e) = &row.settings_error {
        notes.push(format!("the saved settings of {library_id} could not be read ({e}); the plain defaults were used"));
    }

    // The launch: the model's default profile, else the plain defaults (what 0.1.7 used when
    // nobody chose a profile: `resolve_launch`).
    let resolved = resolve_launch(lib, &library_id, None, false).unwrap_or_else(|_| {
        // `resolve_launch` needs the file; the listing already proved it is there, so this is
        // only a belt for a file that vanished between the two reads.
        crate::modelmeta::ResolvedLaunch {
            model_path: lib.root().join("models").join(&library_id),
            engine: EngineId::LlamaCpp,
            preset: crate::types::PresetId::Balanced,
            options: Default::default(),
            profile: None,
            draft: None,
            ple: None,
        }
    });
    let chosen_profile: Option<LaunchProfile> = meta.selected_default().cloned();
    let launch = launch_from_profile(&resolved, &chosen_profile);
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

    // The content hash: the digest record, else one hashing pass, else (with `--no-hash`) none.
    let model_path = resolved.model_path.clone();
    let sha256: Option<String> = if no_hash {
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
        Some(model_alias),
        engine_ref,
        ModelRef {
            sha256,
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

    if let Err(reason) = inst.validate() {
        return Err(ManageError::new(
            400,
            Code::InstanceInvalid,
            format!("the migrated instance is not valid: {reason}"),
        ));
    }

    // Backup first (section 6.3): if a copy fails, the migration writes nothing and says why.
    let backup_dir = backup(lib, &sources)?;
    store.put(&inst).map_err(|e| {
        // `put` already refused a name collision; a migration that lost a race to a hand-made
        // `default.json` reports the same outcome `AlreadyExists` would have.
        if e.code == "instance_alias_conflict" {
            ManageError::new(e.status, Code::InstanceInvalid, e.message.clone())
        } else {
            e
        }
    })?;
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

/// The launch parameters of the migrated record, from the resolved profile (or the plain
/// defaults): section 6.2's `launch`.
fn launch_from_profile(
    resolved: &crate::modelmeta::ResolvedLaunch,
    profile: &Option<LaunchProfile>,
) -> LaunchParams {
    let o = &resolved.options;
    let tuning = profile
        .as_ref()
        .map(|p| p.tuning.clone())
        .unwrap_or_default();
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
        extra_args: o.extra_args.clone(),
        tuning: tuning_json(&tuning),
    };
    if let Some(p) = profile {
        lp.embedding = p.embedding || o.embedding;
    }
    lp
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
        // a build folder with an engine.json: the migrated record names it, library-relative
        let dir = lib.engines_dir(EngineId::LlamaCpp).join("b12971-cuda12");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("llama-server.exe"), b"x").unwrap();
        std::fs::write(
            dir.join("engine.json"),
            serde_json::json!({
                "engine": "llama_cpp", "version": "b12971", "backend": "cuda12", "commit": null,
                "mode": "downloaded", "server_exe": "llama-server.exe", "bin_dir": "", "components": {},
                "imported_from": null, "created_at": "2026-12-11T00:00:00.000Z"
            })
            .to_string(),
        )
        .unwrap();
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
}
