//! Opt-in workbench receipts. No default startup path calls this module.
//!
//! The host supplies a freshly approved adapter plan and keeps its file locks
//! through publication. Only the regular registry starts an engine. Saving is
//! separate so a failed cache write never turns a live process into a failed
//! start. A cache hit is only a comparison, never permission to launch,
//! convert, open a cached path, or bypass adapter checks.

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, Weak,
    },
};

use plinth_core::{hash::sha256_bytes, msg::Code};
use serde::{Deserialize, Serialize};

use super::{
    Artifacts, ContentProof, Definition, EffectiveLaunch, FileStamp, LaunchIdentity, Ple, Record,
    Vision, Wire,
};
use crate::{
    instances::{
        gateway_lock::{self, GatewayLock},
        resolve_model_identity, Instance, InstanceLaunch, InstanceRegistry, InstanceStore,
    },
    manage::ManageError,
    runner::{InstanceRunner, RunnerOutcome},
    types::{InputIdentity, MmprojChoice},
};

const DIR: &str = "launch-identities";

fn detail(e: impl std::fmt::Display) -> String {
    e.to_string()
}

// Only the library supplied by the host and a validated alias select a path.
// In particular, reject a junction redirecting this directory into instances/.
fn plain(path: &Path, directory: bool) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(detail(e)),
        Ok(m) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if m.file_attributes() & 0x400 != 0 {
                    return Err("unexpected reparse point in launch storage".into());
                }
            }
            if (directory && m.is_dir()) || (!directory && m.is_file()) {
                Ok(())
            } else {
                Err("unexpected file type in launch storage".into())
            }
        }
    }
}

fn check_legacy_paths(store: &InstanceStore, alias: &str) -> Result<(), String> {
    let legacy = store.path(alias).map_err(|e| e.message)?;
    plain(&store.dir(), true)?;
    plain(&legacy, false)?;
    plain(&store.dir().join(crate::instances::LOCK_FILE), false)
}

fn location(store: &InstanceStore, alias: &str) -> Result<PathBuf, String> {
    check_legacy_paths(store, alias)?;
    let dir = store.library().root().join(DIR);
    plain(&dir, true)?;
    let path = dir.join(format!("{alias}.json"));
    plain(&path, false)?;
    Ok(path)
}

// A copied record must miss even if the other library has a byte-for-byte
// copy of the alias. No absolute paths are persisted. This checksum detects
// corruption and relocation, and is not an authentication mechanism.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    checksum: String,
    definition: Record,
}

fn checksum(store: &InstanceStore, record: &Record) -> Result<String, String> {
    let root = store.library().root().canonicalize().map_err(detail)?;
    let mut data = root.as_os_str().as_encoded_bytes().to_vec();
    data.push(0);
    serde_json::to_writer(&mut data, record).map_err(detail)?;
    Ok(sha256_bytes(&data))
}

/// Historical comparison only. Even a clean stopped match can predate a
/// launch whose diagnostics and revocation both failed. Never act on it.
/// Compare against *both* the caller's current selection and the disk
/// definition under the legacy writer lock. Every error requires re-planning.
/// The caller must independently supply approval and current content hashes.
/// This synchronous operation belongs on a blocking thread in the desktop.
pub fn recheck(
    store: &InstanceStore,
    current: &Instance,
    fresh: &LaunchIdentity,
    approved: &InputIdentity,
    now: &InputIdentity,
) -> Result<(), String> {
    if !approved.same_inputs(now) {
        return Err("fresh input approval required".into());
    }
    let path = location(store, &current.alias)?;
    if !path.try_exists().map_err(detail)? || !store.exists(&current.alias) {
        return Err("missing launch identity or instance".into());
    }
    let _lock = store.lock_write().map_err(|e| e.message)?;
    let revoked = path.with_extension("revoked");
    plain(&revoked, false)?;
    let bytes = fs::read(&path).map_err(detail)?;
    let Saved {
        checksum: expected,
        definition,
    } = serde_json::from_slice(&bytes).map_err(detail)?;
    if definition.schema != super::RECORD_SCHEMA || expected != checksum(store, &definition)? {
        return Err("launch identity is damaged or belongs to a different library".into());
    }
    let saved = definition.checked()?;
    saved.recheck(current, fresh, now)?;
    let disk = store.get(&current.alias).map_err(|e| e.message)?;
    saved.recheck(&disk, fresh, now)?;
    let old = saved.instance();
    let run = old.last_run.as_ref().ok_or("no launch recorded")?;
    if revoked.try_exists().map_err(detail)?
        && fs::read(&revoked).map_err(detail)? == sha256_bytes(run.run_dir.as_bytes()).as_bytes()
    {
        return Err("a later launch could not record diagnostics".into());
    }
    // A clean stop clears the port and changes state. A failed or different
    // run, or recreation of the alias, invalidates the evidence.
    if old.created_at != disk.created_at
        || old.created_at != current.created_at
        || !disk.last_run.as_ref().is_some_and(|r| {
            r.run_dir == run.run_dir && r.pid == run.pid && r.started_at == run.started_at
        })
    {
        return Err("the recorded instance or launch was replaced".into());
    }
    let active = store.publications.current(&current.alias);
    match disk.last_run.as_ref().map(|r| r.state.as_str()) {
        Some("stopped") if disk.port.is_none() && active.is_none() => Ok(()),
        Some("running")
            if disk.port.is_some() && old.port == disk.port && current.port == disk.port =>
        {
            let proof = active.ok_or("no live launch evidence")?;
            let runner = proof.runner.upgrade().ok_or("runner disappeared")?;
            if !proof.recorded
                || proof.committed.load(Ordering::Relaxed) == 0
                || proof.planned.instance().last_run != disk.last_run
                || proof.planned.instance().port != disk.port
                || current.last_run != disk.last_run
            {
                return Err("no committed identity for this generation".into());
            }
            proof.planned.recheck(&disk, fresh, now)?;
            runner
                .publication_guard(proof.generation)
                .map(|_| ())
                .ok_or_else(|| "runner changed".into())
        }
        _ => Err("launch diagnostics changed".into()),
    }
}

// Resolve names and roles in the adapter, never by joining an untrusted stamp
// to a library path. Only open files from the actual, locked preparation.
fn check_file(path: &Path, stamp: &FileStamp, proof: Option<&ContentProof>) -> Result<(), String> {
    if let Some(proof) = proof {
        return proof.recheck_stamp(path, stamp);
    }
    if FileStamp::capture(&stamp.path, path)? != *stamp {
        return Err("prepared file differs from the approved content".into());
    }
    Ok(())
}
fn check_files(
    paths: &[PathBuf],
    stamps: &[FileStamp],
    proof: Option<&ContentProof>,
) -> Result<(), String> {
    if paths.len() != stamps.len() {
        return Err("prepared input set changed".into());
    }
    for (path, stamp) in paths.iter().zip(stamps) {
        check_file(path, stamp, proof)?;
    }
    Ok(())
}

fn check_prepared(
    store: &InstanceStore,
    inst: &Instance,
    launch: &InstanceLaunch,
    id: &LaunchIdentity,
    proof: Option<&ContentProof>,
) -> Result<(), String> {
    let p = &launch.prepared;
    let b = &p.build;
    let o = &p.options;
    let build = &id.build;
    let build_dir = store.library().root().join(
        build
            .build_dir
            .as_deref()
            .ok_or("missing build directory")?,
    );
    if b.engine_id.as_engine_id() != Some(build.id)
        || b.engine_id != launch.engine.manifest().engine_id
        || Some(&b.version) != build.version.as_ref()
        || Some(b.backend) != build.backend
        || b.commit != build.commit
        || b.build_dir.canonicalize().map_err(detail)?
            != build_dir.canonicalize().map_err(detail)?
        || o.build
            .as_ref()
            .is_some_and(|r| Some(r) != build.configured_build().as_ref())
        || EffectiveLaunch::from_options(id.effective.profile.clone(), launch.preset.id, o)
            != id.effective
    {
        return Err("prepared build or launch parameters changed".into());
    }
    // Resolve through the registry's model policy, including content-store
    // blobs and in-place imports. Equal bytes in another library are not a
    // substitute for the selected row and its actual locked input.
    let model = resolve_model_identity(store.library(), &inst.model, &crate::adapter::NoProgress)
        .map_err(|e| e.message)?;
    let first = p.model.files.first().ok_or("missing prepared model")?;
    if model.path.canonicalize().map_err(detail)? != first.canonicalize().map_err(detail)?
        || model.sha256 != id.shards[0].sha256
    {
        return Err("prepared model differs from the selected library entry".into());
    }
    let inputs = p
        .model
        .files
        .iter()
        .chain(&p.model.companions)
        .chain(o.draft_model.iter())
        .chain(o.ple_gguf.iter())
        .chain(p.artifacts.get("mmproj"));
    for path in inputs {
        let file_id = plinth_runtime::filelock::identity_of(path).map_err(detail)?;
        if !launch.locks.iter().any(|lock| {
            lock.identity() == file_id && lock.kind() == plinth_runtime::filelock::LockKind::Start
        }) {
            return Err("a prepared input has no start lock".into());
        }
    }
    match (&id.vision, &o.mmproj) {
        (Vision::Auto(_), None) | (Vision::Off, Some(MmprojChoice::Off)) => {}
        (Vision::File(f), Some(MmprojChoice::File(path))) => {
            if p.artifacts.get("mmproj").is_some_and(|used| used != path) {
                return Err("the prepared projector replaced the explicit file".into());
            }
            check_file(path, f, proof)?;
        }
        _ => return Err("prepared vision choice changed".into()),
    }
    if build.id == crate::types::EngineId::LlamaCpp {
        match (&id.vision, p.artifacts.get("mmproj")) {
            (Vision::Auto(None) | Vision::Off, None) => {}
            (Vision::Auto(Some(f)), Some(path)) => check_file(path, f, proof)?,
            (Vision::File(_), Some(_)) => {}
            _ => return Err("prepared projector changed".into()),
        }
        if p.artifacts.get("draft") != o.draft_model.as_ref() {
            return Err("prepared draft differs from the launch choice".into());
        }
    }
    match (&id.ple, &o.ple_gguf) {
        (Ple::Auto(_), None) => {}
        (Ple::File(f), Some(path)) => check_file(path, f, proof)?,
        _ => return Err("prepared PLE choice changed".into()),
    }
    if let Some(path) = p.artifacts.get("ple") {
        match &id.ple {
            Ple::Auto(Some(f)) => check_file(path, f, proof)?,
            Ple::File(_) if o.ple_gguf.as_ref() == Some(path) => {}
            _ => return Err("prepared PLE table changed".into()),
        }
    }
    check_files(&p.model.files, &id.shards, proof)?;
    check_files(&p.model.companions, &id.companions, proof)?;
    if id.draft.len() > 1 && build.id == crate::EngineId::LlamaCpp {
        let draft = crate::types::ModelFiles::from_gguf(
            o.draft_model.as_deref().ok_or("missing draft")?,
        ).map_err(detail)?;
        check_files(&draft.shards, &id.draft, proof)?;
        for path in &draft.shards {
            let file_id = plinth_runtime::filelock::identity_of(path).map_err(detail)?;
            if !launch.locks.iter().any(|l| l.identity() == file_id
                && l.kind() == plinth_runtime::filelock::LockKind::Start) {
                return Err("unlocked draft shard".into());
            }
        }
    } else {
        check_files(o.draft_model.as_slice(), &id.draft, proof)?;
    }
    if let Artifacts::Derived { fingerprint, files } = &id.artifacts {
        if fingerprint != &p.fingerprint {
            return Err("conversion fingerprint changed".into());
        }
        for (role, stamp) in files {
            check_file(
                p.artifacts.get(role).ok_or("missing prepared artifact")?,
                stamp,
                proof,
            )?;
        }
    }
    Ok(())
}

// The host store and its clones share publication evidence. A weak runner
// identifies the actual runner object without keeping it (or its job) alive.
#[derive(Debug, Clone, Default)]
pub(in crate::instances) struct Publications(Arc<Mutex<BTreeMap<String, Arc<Publication>>>>);

#[derive(Debug)]
struct Publication {
    // Auto offload is sized against pre-launch free memory. Rechecking a live
    // session must reconstruct its argv with those facts, including on re-adoption.
    session_hardware: Option<crate::HardwareFacts>,
    session: Option<Weak<()>>,
    runner: Weak<InstanceRunner>,
    generation: u64,
    planned: Definition,
    recorded: bool,
    issued: AtomicU64,
    committed: AtomicU64,
}

impl Publications {
    fn current(&self, alias: &str) -> Option<Arc<Publication>> {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(alias)
            .cloned()
    }

    pub(in crate::instances) fn retire(&self, runner: &Arc<InstanceRunner>) {
        let mut active = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if active
            .get(runner.alias())
            .is_some_and(|p| p.runner.ptr_eq(&Arc::downgrade(runner)))
        {
            active.remove(runner.alias());
        }
    }

    // A failed schema-one replacement can leave a perfectly readable stopped
    // predecessor on disk. Fence that specific run for independent readers
    // too. Do not remove, truncate or promote the existing receipt.
    pub(in crate::instances) fn invalidate(&self, store: &InstanceStore, previous: &Instance) {
        let Some(run) = &previous.last_run else {
            return;
        };
        let Ok(path) = location(store, &previous.alias) else {
            return;
        };
        if !path.is_file() {
            return;
        }
        let revoked = path.with_extension("revoked");
        if plain(&revoked, false).is_ok() {
            let _ = replace(
                &revoked,
                sha256_bytes(run.run_dir.as_bytes()).as_bytes(),
                || Ok(()),
            )
            .and_then(|_| sync_parent(&revoked));
        }
    }
}

/// Watch one alias from the beginning of this host's ownership. No disk
/// receipt or prior publication can establish a new session.
pub struct HostWatch<'host> {
    registry: &'host InstanceRegistry,
    _owner: &'host GatewayLock,
    alias: String,
    previous: Weak<Publication>,
}

impl<'host> HostWatch<'host> {
    /// Begin before publishing. Acquiring a new library lock while keeping
    /// an old registry alive must not re-certify its still-running child.
    pub fn begin(
        registry: &'host InstanceRegistry,
        owner: &'host GatewayLock,
        alias: &str,
    ) -> Option<Self> {
        if owner.path() != gateway_lock::path(registry.library()) {
            return None;
        }
        let previous = registry.store().publications.current(alias);
        Some(Self {
            registry,
            _owner: owner,
            alias: alias.to_owned(),
            previous: previous.as_ref().map(Arc::downgrade).unwrap_or_default(),
        })
    }

    /// Observe an exact in-process publication. This alone is never an
    /// authorization. A replacement runner may repeat the numeric generation.
    pub fn observe(&self) -> Option<LiveGeneration<'_>> {
        let publication = self.registry.store().publications.current(&self.alias)?;
        if !publication.recorded
            || publication.committed.load(Ordering::Relaxed) == 0
            || match &publication.session {
                Some(epoch) => !epoch.ptr_eq(&Arc::downgrade(&self._owner.epoch)),
                None => self.previous.ptr_eq(&Arc::downgrade(&publication)),
            }
        {
            return None;
        }
        Some(LiveGeneration {
            registry: self.registry,
            publication: Arc::downgrade(&publication),
        })
    }
}

/// An observation cannot outlive its host or keep a retired publication alive.
pub struct LiveGeneration<'host> {
    registry: &'host InstanceRegistry,
    publication: Weak<Publication>,
}

impl LiveGeneration<'_> {
    /// Publish only the exact, still-live temporary llama.cpp route on the same gateway.
    /// All endpoint use stays inside the final generation guard. A stale or foreign
    /// observation cannot publish a runner, even when the numeric generation repeats.
    pub fn adopt_workbench(
        self, host: &Arc<crate::host::EngineHost>, expected: Option<u64>,
        expected_runner: crate::runner::RunnerToken,
        launch: &InstanceLaunch, fresh: &LaunchIdentity, approved: &InputIdentity, now: &InputIdentity,
    ) -> Option<crate::host::AdoptedRun> {
        let proof = self.publication.upgrade()?;
        let _owner = proof.session.as_ref()?.upgrade()?;
        let runner = proof.runner.upgrade()?;
        let token = crate::runner::RunnerToken { runner_id: runner.id(), generation: proof.generation };
        if token != expected_runner {
            return None;
        }
        let registry = self.registry;
        let alias = proof.planned.instance().alias.clone();
        let model_path = launch.prepared.model.first()?.to_owned();
        let build = fresh.build.configured_build()?;
        let mut options = launch.prepared.options.clone();
        options.mmproj = Some(launch.prepared.artifacts.get("mmproj")
            .cloned().map(MmprojChoice::File).unwrap_or(MmprojChoice::Off));
        let hardware = proof.session_hardware.clone()?;
        let mut adopted = None;
        self.consume(launch, fresh, approved, now, |pid, port| {
            let info = crate::host::RunInfo {
                engine: fresh.build.id, build, commit: fresh.build.commit.clone(),
                model_name: launch.prepared.model.name.clone(), model_path, options,
                model_library_id: Some(proof.planned.instance().model.library_id.clone()),
                preset: launch.preset.id, hardware, origin: crate::host::LoadOrigin::Manual,
                port, alias: alias.clone(), instance: String::new(), generation: 0,
                ready_ms: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default().as_millis() as i64,
            };
            adopted = host.adopt_confirmed(registry, info, expected, runner, token, pid)
                .map(|generation| crate::host::AdoptedRun {
                    generation, alias, runner_generation: token.generation, runner_id: token.runner_id,
                });
        })?;
        adopted
    }

    /// On a blocking thread, supply a freshly resolved, approved preparation
    /// with its input locks. None means unconfirmed: keep the ordinary user
    /// start path available. The callback must be short and synchronous. Do
    /// not re-enter the registry, perform I/O, or defer use of the endpoint.
    pub fn consume(
        self,
        launch: &InstanceLaunch,
        fresh: &LaunchIdentity,
        approved: &InputIdentity,
        now: &InputIdentity,
        consume: impl FnOnce(u32, u16),
    ) -> Option<()> {
        let proof = self.publication.upgrade()?;
        let expected = proof.planned.instance();
        let store = self.registry.store();
        let run = expected.last_run.as_ref()?;
        let (pid, port) = (run.pid?, expected.port?);
        if run.state != "running" || !approved.same_inputs(now) {
            return None;
        }
        proof.planned.recheck(expected, fresh, now).ok()?;
        check_prepared(store, expected, launch, fresh, launch.content.as_ref()).ok()?;
        // Rebuild only the adapter's spec, using the published port. Match
        // the runner's canonicalization before comparing argv, env and files.
        let mut spec = launch
            .engine
            .launch(&launch.prepared, &launch.preset, proof.session_hardware.as_ref().unwrap_or(&launch.hw), port)
            .ok()?;
        spec.executable = spec.validate(&launch.prepared.build.build_dir, port).ok()?;
        let dir = store.library().root().join(&run.run_dir);
        self.registry.with_current_plan(expected, &spec, |runner| {
            if !proof.runner.ptr_eq(&Arc::downgrade(runner)) {
                return None;
            }
            // A temporary entry has no disk definition. with_current_plan has
            // already checked the full entry under the registry lifecycle lock.
            let _writer = if proof.session.is_none() {
                check_legacy_paths(store, &expected.alias).ok()?;
                let writer = store.lock_write().ok()?;
                if store.get(&expected.alias).ok()? != *expected {
                    return None;
                }
                Some(writer)
            } else {
                None
            };
            let active = store.publications.0.lock().ok()?;
            if !Arc::ptr_eq(active.get(&expected.alias)?, &proof) {
                return None;
            }
            runner.with_publication(proof.generation, pid, port, &dir, || consume(pid, port))
        })
    }
}

/// Single-use proof tied to the actual launch. Callers cannot construct one
/// from a saved definition, a PID, or a separately supplied runner outcome.
pub struct PublishedLaunch {
    store: InstanceStore,
    outcome: RunnerOutcome,
    publication: Arc<Publication>,
    sequence: u64,
}

impl PublishedLaunch {
    pub(in crate::instances) fn bind(
        store: &InstanceStore,
        runner: &Arc<InstanceRunner>,
        outcome: &RunnerOutcome,
        generation: u64,
        mut planned: Definition,
        diagnostics: Option<Instance>,
        session: Option<Weak<()>>,
        hardware: &crate::HardwareFacts,
    ) -> Self {
        // Only the registry's locked compare-and-update may supply the
        // first-shard hash and launch diagnostics for this exact plan.
        let recorded = diagnostics.is_some();
        if let (Wire::Recorded(record), Some(stored)) = (&mut planned.0, diagnostics) {
            record.instance = stored;
        }
        let publication = Arc::new(Publication {
            session_hardware: session.as_ref().map(|_| hardware.clone()),
            session,
            runner: Arc::downgrade(runner),
            generation,
            planned,
            recorded,
            issued: AtomicU64::new(1),
            committed: AtomicU64::new(0),
        });
        store
            .publications
            .0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(outcome.alias.clone(), publication.clone());
        Self {
            store: store.clone(),
            outcome: outcome.clone(),
            publication,
            sequence: 1,
        }
    }

    pub(in crate::instances) fn reuse(
        store: &InstanceStore,
        runner: &Arc<InstanceRunner>,
        outcome: &RunnerOutcome,
        requested: Definition,
    ) -> Result<Self, ManageError> {
        let mismatch = || {
            ManageError::new(
                409,
                Code::InstanceInvalid,
                "the running launch has no matching published plan; re-plan before reuse",
            )
        };
        let publication = store
            .publications
            .current(&outcome.alias)
            .ok_or_else(mismatch)?;
        if !publication.recorded
            || !publication.runner.ptr_eq(&Arc::downgrade(runner))
            || publication.planned != requested
            || runner.publication_guard(publication.generation).is_none()
        {
            return Err(mismatch());
        }
        let sequence = publication.issued.fetch_add(1, Ordering::Relaxed) + 1;
        Ok(Self {
            store: store.clone(),
            outcome: outcome.clone(),
            publication,
            sequence,
        })
    }

    /// Use only for a user-approved preparation. Validation and hashing run
    /// before the existing checked start, outside the instance writer lock.
    pub async fn start_for(
        registry: &InstanceRegistry,
        expected: &Instance,
        launch: InstanceLaunch,
        identity: LaunchIdentity,
        approved: &InputIdentity,
        now: &InputIdentity,
    ) -> Result<Self, ManageError> {
        Self::start_checked(registry, expected, launch, identity, approved, now, None).await
    }

    /// Use the token returned by registration, never a new lookup by alias.
    pub async fn start_workbench(
        registry: &InstanceRegistry,
        registered: crate::runner::RunnerToken,
        expected: &Instance,
        launch: InstanceLaunch,
        identity: LaunchIdentity,
        approved: &InputIdentity,
        now: &InputIdentity,
    ) -> Result<Self, ManageError> {
        Self::start_checked(registry, expected, launch, identity, approved, now, Some(registered)).await
    }

    /// Preflight a replacement while the resident and the new input locks are
    /// still held. The actual start repeats these checks under its own token.
    pub fn check_workbench(
        store: &InstanceStore, instance: &Instance, launch: &InstanceLaunch, identity: &LaunchIdentity,
    ) -> Result<(), String> {
        check_legacy_paths(store, &instance.alias)?;
        check_prepared(store, instance, launch, identity, launch.content.as_ref())
    }

    async fn start_checked(
        registry: &InstanceRegistry,
        expected: &Instance,
        launch: InstanceLaunch,
        identity: LaunchIdentity,
        approved: &InputIdentity,
        now: &InputIdentity,
        session: Option<crate::runner::RunnerToken>,
    ) -> Result<Self, ManageError> {
        let invalid = |reason: String| ManageError::new(409, Code::InstanceInvalid, reason);
        let planned =
            Definition::record(expected.clone(), identity, approved, now).map_err(invalid)?;
        let store = registry.store().clone();
        let content = launch.content.clone();
        let (mut launch, planned) = tokio::task::spawn_blocking(move || {
            let inst = planned.instance();
            let id = planned.identity().expect("fresh record");
            check_legacy_paths(&store, &inst.alias)?;
            check_prepared(&store, inst, &launch, id, content.as_ref())?;
            if session.is_some() {
                // Only a real workbench start asks the build. Rechecking a
                // publication reads these answers with its original hardware.
                launch.engine.device_set(&launch.prepared, &launch.hw);
                // The lifecycle guard compares the exact entry and runner below.
                return Ok((launch, planned));
            }
            let disk = store.get(&inst.alias).map_err(|e| e.message)?;
            if disk.created_at != inst.created_at
                || disk.model != inst.model
                || disk.engine != inst.engine
                || disk.launch != inst.launch
                || disk.model_alias != inst.model_alias
            {
                return Err("instance changed before launch".to_string());
            }
            Ok((launch, planned))
        })
        .await
        .map_err(|e| invalid(detail(e)))?
        .map_err(invalid)?;
        let (_, receipt) = registry
            .start_with_plan(
                &expected.alias,
                launch.arguments(),
                Some(expected),
                Some(planned),
                session,
            )
            .await?;
        receipt.ok_or_else(|| invalid("the runner did not publish this launch".into()))
    }

    /// The runner that actually published, never the generation found by a later lookup.
    pub fn token(&self) -> Option<crate::runner::RunnerToken> {
        Some(crate::runner::RunnerToken {
            runner_id: self.publication.runner.upgrade()?.id(),
            generation: self.publication.generation,
        })
    }

    pub fn outcome(&self) -> &RunnerOutcome {
        &self.outcome
    }

    /// After resolving the live choices and inputs again, call on a blocking
    /// thread. A failure leaves the running engine alone. Never retry against
    /// another launch, even if its PID or port was reused.
    pub fn save(self, fresh: &LaunchIdentity, now: &InputIdentity) -> Result<(), String> {
        let Self {
            store,
            outcome,
            publication,
            sequence,
        } = self;
        let runner = publication.runner.upgrade().ok_or("runner disappeared")?;
        let planned = &publication.planned;
        let before = planned.instance();
        planned.recheck(before, fresh, now)?;
        if let Some(epoch) = &publication.session {
            // No schema-one record and no sidecar for a temporary route. Commit
            // only in this owning gateway's live publication, never on disk.
            let _owner = epoch.upgrade().ok_or("gateway detached")?;
            let active = store.publications.0.lock().map_err(detail)?;
            if !publication.recorded
                || !active.get(&before.alias).is_some_and(|p| Arc::ptr_eq(p, &publication))
                || publication.committed.load(Ordering::Relaxed) >= sequence
            {
                return Err("workbench publication changed".into());
            }
            let _guard = runner.publication_guard(publication.generation)
                .ok_or("workbench runner changed")?;
            publication.committed.store(sequence, Ordering::Relaxed);
            return Ok(());
        }
        let path = location(&store, &before.alias)?;
        let _lock = store.lock_write().map_err(|e| e.message)?;
        let mut disk = store.get(&before.alias).map_err(|e| e.message)?;
        if !publication.recorded
            || !store
                .publications
                .current(&before.alias)
                .is_some_and(|p| Arc::ptr_eq(&p, &publication))
            || publication.committed.load(Ordering::Relaxed) >= sequence
        {
            return Err("launch diagnostics failed or a newer receipt superseded this one".into());
        }
        planned.recheck(&disk, fresh, now)?;
        let run = disk.last_run.as_ref().ok_or("missing launch diagnostics")?;
        if before.created_at != disk.created_at
            || before.last_run != disk.last_run
            || outcome.alias != disk.alias
            || run.state != "running"
            || outcome.pid.is_none()
            || run.pid != outcome.pid
            || outcome.port.is_none()
            || disk.port != outcome.port
            || outcome.run_dir.as_ref() != Some(&store.library().root().join(&run.run_dir))
        {
            return Err("the published instance changed before saving".into());
        }
        disk.last_exit = None;
        let Wire::Recorded(mut record) = planned.0.clone() else {
            unreachable!()
        };
        record.instance = disk;
        let saved = Saved {
            checksum: checksum(&store, &record)?,
            definition: *record,
        };
        let bytes = serde_json::to_vec(&saved).map_err(detail)?;
        let dir = path.parent().expect("sidecar directory");
        fs::create_dir_all(dir).map_err(detail)?;
        plain(dir, true)?;
        replace(&path, &bytes, || {
            runner
                .publication_guard(publication.generation)
                .ok_or_else(|| "the runner stopped or switched before saving".to_string())
        })?;
        // The rename is visible even if syncing the directory then fails.
        // From this point on, an older writer must never supersede it.
        publication.committed.store(sequence, Ordering::Relaxed);
        sync_parent(&path)
    }
}

fn replace<G>(
    path: &Path,
    bytes: &[u8],
    still_current: impl FnOnce() -> Result<G, String>,
) -> Result<(), String> {
    let dir = path.parent().expect("sidecar directory");
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(detail)?;
    tmp.write_all(bytes).map_err(detail)?;
    tmp.as_file().sync_all().map_err(detail)?;
    let guard = still_current()?;
    plinth_runtime::filelock::replace_file(tmp.path(), path).map_err(detail)?;
    drop(guard);
    Ok(())
}

fn sync_parent(_path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    fs::File::open(_path.parent().expect("sidecar directory"))
        .and_then(|d| d.sync_all())
        .map_err(detail)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_commit_keeps_the_complete_previous_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("local.json");
        replace(&path, b"first", || Ok(())).unwrap();
        let result = replace(&path, b"second", || {
            Err::<(), _>("publication changed".into())
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"first");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        replace(&path, b"third", || Ok(())).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"third");
    }
}
