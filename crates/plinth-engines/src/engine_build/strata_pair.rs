//! Opt-in, external Strata installation rows. No selection, activation or launch.
//! Obtain the signed snapshot before taking any package lock. Only the production
//! updater for this library can supply it to the public entry points.
use super::{installed_record, EngineJson, ENGINE_JSON};
use crate::{
    engine_manifest::TrustedManifest,
    library::{utc_iso, Library},
    strata::{
        package_host::{current_sequence as current, install_lock, plain_path, VerifiedPackageHost},
        package_policy::SignedPackagePolicy,
        packages::{Activation, Key, Kind, Store},
    },
    types::{Backend, EngineId, InstallMode, InstalledBuild},
    update::Updater,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Result, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

// Hidden from ordinary version/backend discovery, including older readers.
pub(crate) const PREFIX: &str = ".strata-pair-";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pair {
    engine: Key,
    control: Key,
    sources: String,
    files: BTreeMap<String, String>,
}

fn directory(engine: &Key, control: &Key) -> String {
    let keys = format!("{}\0{}", engine.directory(), control.directory());
    format!("{PREFIX}{}", plinth_core::hash::sha256_bytes(keys.as_bytes()))
}

impl Pair {
    pub(super) fn directory(&self) -> String {
        directory(&self.engine, &self.control)
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn identity(path: &Path) -> Result<String> {
    plain_path(path)?;
    if !path.is_file() {
        return Err(invalid("missing paired installation file"));
    }
    plinth_runtime::filelock::identity_of(path)
        .map(|id| id.token())
        .map_err(|_| invalid("cannot identify paired installation file"))
}

fn text(path: &Path) -> Result<String> {
    path.to_str().map(str::to_owned).ok_or_else(|| invalid("unrepresentable installation path"))
}

fn control(a: &Activation) -> Result<&crate::strata::packages::Installed> {
    a.control.as_ref().ok_or_else(|| invalid("explicit Strata Control required"))
}

// Call only after Store::assess has reopened both canonical roots, including
// their archive proofs. Do not follow any path supplied by an engine.json.
fn record(a: &Activation, backend: Backend, created_at: String) -> Result<EngineJson> {
    let engine = &a.package;
    let ctl = control(a)?;
    let windows = engine.key.track.platform.as_deref() == Some("windows-x86_64");
    let python = ctl.root.join(if windows { "python/python.exe" } else { "python/bin/python" });
    let exe = engine.root.join(&engine.entry);
    let bundle = ctl.root.join("BUNDLE.json");
    let mut components = BTreeMap::from([
        ("python".into(), text(&python)?),
        ("control_dir".into(), text(&ctl.root)?),
        ("release_json".into(), text(&bundle)?),
    ]);
    let mut files = BTreeMap::new();
    for (role, path) in [
        ("entry", exe.clone()),
        ("manifest", engine.root.join("engine-component.json")),
        ("python", python),
        ("bundle", bundle),
        ("control", ctl.root.join(&ctl.entry)),
        ("server", ctl.root.join("serve/server.py")),
    ] {
        files.insert(role.to_owned(), identity(&path)?);
    }
    if engine.key.track.kind == Kind::Q4Lite {
        let gguf = engine.root.join(if windows { "strata.exe" } else { "strata" });
        files.insert("gguf".into(), identity(&gguf)?);
        components.insert("gguf_exe".into(), text(&gguf)?);
    }
    let sources = serde_json::to_vec(&(&engine.source, &ctl.source))?;
    Ok(EngineJson {
        engine: EngineId::Strata,
        version: engine.key.version.clone(),
        backend,
        commit: None,
        mode: InstallMode::Referenced,
        server_exe: text(&exe)?,
        bin_dir: text(&engine.root)?,
        components,
        imported_from: Some(engine.root.clone()),
        created_at,
        // No ordinary build manifest. Trust comes from both verified archives.
        manifest: Some(false),
        strata_pair: Some(Pair {
            engine: engine.key.clone(),
            control: ctl.key.clone(),
            sources: plinth_core::hash::sha256_bytes(&sources),
            files,
        }),
    })
}

struct Locks {
    // Fields drop in this order: registration, package destinations, host keys.
    _row: File,
    _destinations: [File; 2],
    _keys: [File; 2],
}

fn acquire(store: &Store<'_>, a: &Activation, backend: Backend) -> Result<(Locks, PathBuf)> {
    let engine = &a.package;
    let ctl = control(a)?;
    if !engine.key.track.kind.executable()
        || ctl.key.track.kind != Kind::Control
        || engine.root != store.destination(&engine.key)
        || ctl.root != store.destination(&ctl.key)
        || engine.source.is_none()
        || !ctl.source.as_ref().is_some_and(|asset| {
            asset.source.sha256 == ctl.key.fingerprint && asset.source.sha256 == ctl.key.build_id
        })
        || !engine.aliases.iter().any(|alias| alias == backend.as_str())
    {
        return Err(invalid("expected two exact release destinations and the selected backend"));
    }
    let mut keys = [&engine.key, &ctl.key];
    keys.sort_by_key(|key| key.directory());
    let lib = store.library_root();
    let host = [install_lock(lib, keys[0])?, install_lock(lib, keys[1])?];
    let destinations = [store.lock(&keys[0].directory())?, store.lock(&keys[1].directory())?];
    let name = directory(&engine.key, &ctl.key);
    let row = store.lock(&name)?;
    let dir = Library::new(lib).build_dir(EngineId::Strata, &name);
    plain_path(&dir)?;
    Ok((Locks { _row: row, _destinations: destinations, _keys: host }, dir))
}

fn read(dir: &Path, a: &Activation, backend: Backend) -> Result<(InstalledBuild, String)> {
    let file = dir.join(ENGINE_JSON);
    let id = identity(&file)?;
    if fs::metadata(&file)?.len() > 1024 * 1024 || fs::read_dir(dir)?.count() != 1 {
        return Err(invalid("unexpected Strata pair registration layout"));
    }
    let bytes = fs::read(&file)?;
    let stored: EngineJson = serde_json::from_slice(&bytes)?;
    // A multi-architecture package can be reopened with any backend alias it
    // declares. The persisted locator keeps its creator's backend byte-for-byte;
    // validate that complete row against the stored backend, then return the
    // explicitly requested backend without rewriting the existing record.
    if !a.package.aliases.iter().any(|alias| alias == stored.backend.as_str())
        || !a.package.aliases.iter().any(|alias| alias == backend.as_str())
    {
        return Err(invalid("Strata pair registration uses an undeclared backend"));
    }
    let persisted = record(a, stored.backend, stored.created_at.clone())?;
    if bytes != serde_json::to_vec_pretty(&persisted)? || identity(&file)? != id {
        return Err(invalid("Strata pair registration changed or belongs to another selection"));
    }
    let expected = record(a, backend, stored.created_at)?;
    let build = installed_record(dir, expected).ok_or_else(|| invalid("missing registered entry"))?;
    Ok((build, format!("{id}:{}", plinth_core::hash::sha256_bytes(&bytes))))
}

#[cfg(test)]
std::thread_local! {
    static AFTER_PAIR_STAGE_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
}

#[cfg(test)]
fn set_after_pair_stage_hook(hook: impl FnOnce() + 'static) {
    AFTER_PAIR_STAGE_HOOK.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(hook));
    });
}

#[cfg(test)]
fn clear_after_pair_stage_hook() {
    AFTER_PAIR_STAGE_HOOK.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

fn run_after_pair_stage_hook() {
    #[cfg(test)]
    AFTER_PAIR_STAGE_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().take() {
            hook();
        }
    });
}

fn publish(store: &Store<'_>, dir: &Path, a: &Activation, backend: Backend) -> Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(_) => return read(dir, a, backend).map(|_| ()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let row = record(a, backend, utc_iso(SystemTime::now()))?;
    let bytes = serde_json::to_vec_pretty(&row)?;
    let locks = store.library_root().join(".locks");
    plain_path(&locks)?;
    fs::create_dir_all(&locks)?;
    plain_path(&locks)?;
    // Stage a complete directory, then publish the whole slot with one
    // no-replace rename. A stop before the rename leaves only hidden staging,
    // never a final empty directory that blocks later registrations.
    let staged = tempfile::Builder::new()
        .prefix(".strata-pair-stage-")
        .tempdir_in(&locks)?;
    plain_path(staged.path())?;
    let staged_file = staged.path().join(ENGINE_JSON);
    let mut file = File::create(&staged_file)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    run_after_pair_stage_hook();
    commit(staged.path(), dir)?;
    let _ = staged.keep();
    Ok(())
}

fn commit(staged: &Path, dir: &Path) -> Result<()> {
    // Publish only a complete staged directory. Never replace an old,
    // empty, or unrecognised slot.
    plain_path(staged)?;
    plain_path(dir)?;
    crate::fsretry::move_file_no_replace(staged, dir)?;
    Ok(())
}

fn verified<T>(
    lib: &Library,
    manifest: &TrustedManifest,
    op: impl FnOnce(&Store<'_>) -> Result<T>,
) -> Result<T> {
    let sequence = current(lib, manifest)?;
    let host = VerifiedPackageHost::new(lib.root(), manifest, sequence)?;
    let policy = SignedPackagePolicy::new(manifest, sequence, &host)?;
    op(&Store::new(lib.root(), &policy)?)
}

fn snapshot(updater: &Updater) -> Result<TrustedManifest> {
    updater.trusted_manifest().map_err(|e| invalid(&e.sentence()))
}

/// Explicitly register already installed packages. May load the signed index
/// before locking. Returns any compatibility advisory without activating either package.
pub fn register(updater: &Updater, selected: &Activation, backend: Backend) -> Result<Option<String>> {
    let manifest = snapshot(updater)?;
    let lib = updater.library();
    verified(lib, &manifest, |store| register_in(store, selected, backend, &manifest))
}

fn register_in(store: &Store<'_>, selected: &Activation, backend: Backend, manifest: &TrustedManifest) -> Result<Option<String>> {
    let (_locks, dir) = acquire(store, selected, backend)?;
    let warning = store.assess(selected)?;
    current(&Library::new(store.library_root()), manifest)?;
    publish(store, &dir, selected, backend)?;
    Ok(warning)
}

/// Keep this guard until handoff. Drop it before awaiting user confirmation.
/// Reopen from the explicit selection after confirmation, then recheck again
/// under the launch file locks before passing the build to a runner.
pub struct LockedPair {
    _locks: Locks,
    lib: Library,
    manifest: TrustedManifest,
    selected: Activation,
    build: InstalledBuild,
    record_id: String,
    warning: Option<String>,
}

impl LockedPair {
    pub fn build(&self) -> &InstalledBuild {
        &self.build
    }

    pub fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }

    pub fn recheck(&self) -> Result<()> {
        verified(&self.lib, &self.manifest, |store| self.recheck_in(store))
    }

    fn recheck_in(&self, store: &Store<'_>) -> Result<()> {
        store.assess(&self.selected)?;
        let (build, id) = read(&self.build.root, &self.selected, self.build.build.backend)?;
        if build != self.build || id != self.record_id {
            return Err(invalid("paired installation changed before handoff"));
        }
        current(&self.lib, &self.manifest)?;
        Ok(())
    }
}

/// Reopen exactly the independently selected packages, never a legacy alias or active pointer.
pub fn reopen(updater: &Updater, selected: &Activation, backend: Backend) -> Result<LockedPair> {
    let manifest = snapshot(updater)?;
    let lib = updater.library();
    verified(lib, &manifest, |store| reopen_in(store, selected, backend, &manifest))
}

fn reopen_in(store: &Store<'_>, selected: &Activation, backend: Backend, manifest: &TrustedManifest) -> Result<LockedPair> {
    let lib = Library::new(store.library_root());
    let (locks, dir) = acquire(store, selected, backend)?;
    let before = identity(&dir.join(ENGINE_JSON))?;
    let warning = store.assess(selected)?;
    let (build, record_id) = read(&dir, selected, backend)?;
    if before != identity(&dir.join(ENGINE_JSON))? {
        return Err(invalid("registration replaced during package verification"));
    }
    current(&lib, manifest)?;
    Ok(LockedPair {
        _locks: locks,
        lib,
        manifest: manifest.clone(),
        selected: selected.clone(),
        build,
        record_id,
        warning,
    })
}

#[cfg(test)]
mod tests;
