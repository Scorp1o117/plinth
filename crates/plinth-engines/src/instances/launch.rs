//! Handing the registry to a host (`docs/instances-v1.md` sections 2.3, 4.6 and 6.3).
//!
//! The gateway routes requests; it owns no library adapter, no engine build and no hardware facts,
//! so it cannot prepare a launch from an instance record. [`InstanceLauncher`] is the one thing a
//! host gives it: a host that wires a registry in says how a definition becomes a prepared launch,
//! and the management routes (`POST /plinth/v1/instances/<alias>/start`) ask it and then drive the
//! registry's own runner. A gateway without a launcher answers those routes as "not available in
//! this mode", and a gateway without a registry is 0.1.7 exactly.
//!
//! [`attach`] is the wiring itself: the library's gateway lock (one gateway per library, section 8), the
//! store from the library, the 0.1.x migration run eagerly (once, before the first request), the registry,
//! and all of it handed to the gateway.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use crate::contract::{Engine, Prepared};
use crate::gateway::Gateway;
use crate::hardware::HardwareFacts;
use crate::instances::gateway_lock::{self, GatewayLock};
use crate::instances::migrate::migrate_default;
use crate::instances::registry::{InstanceRegistry, InstanceStart};
use crate::instances::{Instance, InstanceStore, MigrationOutcome};
use crate::library::Library;
use crate::manage::ManageError;
use crate::port::PortRegistry;
use crate::runner::{FileLock, RunnerOutcome};
use crate::types::Preset;

/// A boxed future, so the trait can be an object and the gateway can hold an `Arc<dyn ...>`.
pub type LaunchFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// How long a management-route start waits for the publish gate when the caller says nothing.
pub const DEFAULT_READY_TIMEOUT_SECS: u64 = 120;

/// One instance launch, prepared and ready for the registry's runner: exactly the values
/// [`InstanceStart`] borrows, owned here so the gateway can hold them across the start.
pub struct InstanceLaunch {
    pub engine: Arc<dyn Engine>,
    pub prepared: Prepared,
    pub preset: Preset,
    pub hw: HardwareFacts,
    /// The model's occupancy locks, taken by whoever prepared the launch (the runner requires
    /// them, and a failed start releases them when this value is dropped).
    pub locks: Vec<FileLock>,
    pub ready_timeout: Option<Duration>,
    pub poll_interval: Option<Duration>,
    /// Full-content evidence captured for this launch only; never serialized or persisted.
    #[doc(hidden)]
    pub content: Option<crate::instances::identity::ContentProof>,
}

impl InstanceLaunch {
    /// Starts this launch through `registry` (its runner, the publish gate, the port registry) —
    /// the one path an instance start takes, whether it came from a route or from a test.
    /// Consumed: the locks belong to the launch.
    pub async fn start(self, registry: &InstanceRegistry, alias: &str) -> Result<RunnerOutcome, ManageError> {
        self.start_checked(registry, alias, None).await
    }

    /// Reject a launch prepared for a definition that changed while the host was preparing it.
    pub async fn start_for(self, registry: &InstanceRegistry, definition: &Instance) -> Result<RunnerOutcome, ManageError> {
        self.start_checked(registry, &definition.alias, Some(definition)).await
    }

    async fn start_checked(mut self, registry: &InstanceRegistry, alias: &str, expected: Option<&Instance>) -> Result<RunnerOutcome, ManageError> {
        registry.start_checked(alias, self.arguments(), expected).await
    }

    pub(super) fn arguments(&mut self) -> InstanceStart<'_> {
        InstanceStart {
            engine: self.engine.clone(),
            prepared: &self.prepared,
            preset: &self.preset,
            hw: &self.hw,
            locks: std::mem::take(&mut self.locks),
            ready_timeout: self.ready_timeout,
            poll_interval: self.poll_interval,
        }
    }
}

/// What the gateway needs from the program that hosts it: turn one definition into a launch. The
/// CLI's `HostManager` is the real one; a test supplies a fake engine through it.
pub trait InstanceLauncher: Send + Sync {
    fn prepare<'a>(&'a self, definition: &'a Instance) -> LaunchFut<'a, Result<InstanceLaunch, ManageError>>;
}

/// What [`attach`] handed over: the store it opened, the registry the gateway now serves, what the eager
/// migration did (section 6.3: nothing to migrate is a normal outcome, and it is reported here rather
/// than swallowed), and the library's gateway lock (section 8).
pub struct AttachedInstances {
    pub store: InstanceStore,
    pub registry: InstanceRegistry,
    pub migration: Result<MigrationOutcome, ManageError>,
    /// The library's gateway lock, held for as long as this value lives: **the host keeps it for the whole
    /// time its gateway serves**, and dropping it (a clean stop) is what releases the library for the next
    /// gateway. A second host that asks for the same library is refused with `gateway_locked` (409).
    pub lock: GatewayLock,
}

/// Builds the instance store from `library`, takes the library's gateway lock (section 8), runs the 0.1.x
/// migration **eagerly**, builds the registry and hands it — with `launcher` — to `gateway` (sections 2.3,
/// 4.6, 6.3).
///
/// The lock comes first, before the migration writes anything: while a process is this library's gateway,
/// definitions are written only through it. `Err` is the refusal — another process is already the
/// gateway for this library, on this port or on another one — and then nothing was migrated, no engine
/// was started and no route was published.
///
/// The migration runs once, here, before the first request: `default` is written only when no
/// instance exists yet, the 0.1.x files are copied into `instances/backup-<stamp>/` first, and a
/// second start writes nothing. Its failure never keeps the gateway from serving: a library with no
/// instances answers `503 no_model_running` exactly as 0.1.7 did, so the error is returned to the
/// caller (the CLI prints it) instead of being fatal.
pub fn attach(
    gateway: &Gateway,
    library: &Library,
    launcher: Arc<dyn InstanceLauncher>,
    data_dir: Option<&Path>,
    no_hash: bool,
) -> Result<AttachedInstances, ManageError> {
    // Section 8, first: one gateway per library, even when two processes would listen on two ports. The
    // lock, not the port and not the file's text, is the proof.
    let lock = gateway_lock::try_acquire(library, gateway.addr().port())?;
    let migration = migrate_default(library, data_dir, no_hash);
    let store = InstanceStore::new(library);
    let registry = InstanceRegistry::new(store.clone(), Arc::new(PortRegistry::new()));
    gateway.set_launcher(Some(launcher));
    gateway.set_registry(Some(registry.clone()));
    gateway.set_auto_load(gateway_auto_load(data_dir, library));
    Ok(AttachedInstances { store, registry, migration, lock })
}

/// Who may start an instance from a request here, and how long that request waits (sections 5.3
/// and 6.2). Two gateway-side values, resolved exactly as the design says: the new key in the data
/// folder's `settings.json` under `gateway`, else the library's own `autoload.json`, else the 0.1.7
/// default (`allow_remote` false, a request waits 120 seconds — `autoload.json`'s own defaults, so a
/// library without it behaves as 0.1.7 did).
///
/// `autoload.json` is only **read**: the migration and 0.1.9 never write it (section 6.3), and the
/// per-instance half of the decision is the instance's own `auto_load` field.
pub fn gateway_auto_load(data_dir: Option<&Path>, library: &Library) -> crate::gateway::GatewayAutoLoad {
    let old = crate::autoload::AutoLoadConfig::load(library);
    let saved = data_dir.and_then(|dir| plinth_runtime::settings::SettingsStore::at(dir.join("settings.json")).load().ok());
    crate::gateway::GatewayAutoLoad {
        remote: saved.as_ref().and_then(|s| s.gateway.auto_load_remote).unwrap_or(old.allow_remote),
        wait_secs: saved.as_ref().and_then(|s| s.gateway.auto_load_wait_secs).unwrap_or(old.timeout_secs),
    }
}
