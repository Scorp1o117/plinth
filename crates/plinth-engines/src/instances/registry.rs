//! The instance registry (`docs/instances-v1.md` sections 2, 4.1, 5, 8): one [`InstanceRunner`]
//! per alias, created from the store's definition on demand, plus the per-instance queue and the
//! single routing map the gateway reads.
//!
//! The registry is a **value owned by the host**, exactly like the runner: there is no global or
//! static map anywhere. The host builds it once from the library's definitions, hands clones to
//! the gateway (routing, listing) and to the management routes (create/remove/start/stop), and
//! every clone shares the same inner state:
//!
//! * `entries`: alias → the one runner for that alias, its queue and its last launch's engine
//!   value. A runner is created when its definition is loaded or created, never per request, and
//!   two aliases always own two different runners (no shared "current" slot).
//! * one [`RoutingMap`] snapshot behind an `RwLock<Arc<_>>`, rebuilt atomically whenever a
//!   definition is created, removed, or externally changed and picked up by
//!   [`InstanceRegistry::refresh`]. `/v1/models` and `model` routing read the **same** snapshot
//!   object, so the listing can never advertise an id routing refuses (section 4.1).
//! * a short lock around the entries and the map swap. It is never held across a launch: a start
//!   clones the alias's runner/queue out, drops the lock, and only re-acquires it to record the
//!   outcome — so a 30-minute load of `coder` cannot block stopping `default` (section 8).
//!
//! ## Create and remove (section 4.6)
//!
//! * `create` refuses a duplicate `alias` or `model_alias` with `instance_alias_conflict` (the
//!   store re-checks under its write lock, so two processes cannot both pass), writes the
//!   definition, creates the runner, and rebuilds the map **before** answering: a request naming
//!   the new id issued after the acknowledgement is routed, never `model_not_found`.
//! * `remove` refuses (409 `instance_running`) while the instance is `running`, `starting` or
//!   `stopping`. It never stops an instance to remove it: the person stops it first, then
//!   removes it. A `stopped` or `failed` definition can be removed.
//!
//! ## What a start takes
//!
//! [`InstanceRegistry::start`] takes the engine value, the port-free prepared plan, the preset
//! and the hardware facts — the same values the runner's `LaunchRequest` takes, because building
//! a `Prepared` from a definition needs the engine-adapter bridge that the host slice owns. The
//! definition supplies the alias, the queue limits and the restart policy fields; the caller
//! supplies the concrete launch, as the runner slice already requires. On publish the registry
//! keeps the engine value and the launch spec it just launched, so `stop` performs the engine's
//! own graceful plan through the same runner.
//!
//! ## The queue (section 5)
//!
//! One execution slot and at most `queue.waiters` (default 4) FIFO waiters per alias, built from
//! the definition at entry creation. A fifth waiter is refused at once; a waiter that times out
//! (`queue.wait_secs`) or whose client disconnects returns its place without ever holding the
//! slot (its drop removes its own entry in the same step); a state change fails every waiter at
//! once (`instance_stopping` / `instance_failed`) instead of letting them wait out the timeout.
//! A request that was granted the slot runs to completion: nothing revokes the holder's permit.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use plinth_core::msg::Code;
use serde::Serialize;
use tokio::sync::{Mutex, RwLock};

use crate::contract::{Engine, LaunchSpec, Prepared};
use crate::hardware::HardwareFacts;
use crate::instances::identity::{store::PublishedLaunch, Definition};
use crate::instances::{EngineRef, Instance, InstanceStore, QueueParams};
use crate::library::Library;
use crate::manage::ManageError;
use crate::port::PortRegistry;
use crate::runner::{
    InstanceRunner, InstanceView, LaunchRequest, RunnerEvent, RunnerOutcome, RunnerState, RunnerToken,
};
use crate::types::Preset;

fn mem_err(status: u16, code: Code, msg: impl Into<String>) -> ManageError {
    ManageError::new(status, code, msg)
}

/// The canonical key of an id in the routing map: trimmed, case-insensitive (section 4.1:
/// "exact and case-insensitive on the trimmed name").
fn id_key(id: &str) -> String {
    id.trim().to_lowercase()
}

// ---------------------------------------------------------------------------------------------
// The routing map (section 4.1)
// ---------------------------------------------------------------------------------------------

/// One instance's two routed ids. `model_alias` is `None` when the definition declares none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapEntry {
    pub alias: String,
    pub model_alias: Option<String>,
}

impl MapEntry {
    /// The ids this instance contributes, alias first (the listing's order, section 4.2).
    pub fn ids(&self) -> Vec<&str> {
        let mut v = vec![self.alias.as_str()];
        if let Some(ma) = &self.model_alias {
            if !ma.trim().is_empty() {
                v.push(ma.as_str());
            }
        }
        v
    }
}

/// What a `model` name resolves to in the map (section 4.1 rules 2 and the duplicate refusal).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdResolution {
    /// The instance that declares the id.
    Found(String),
    /// Two records claim the id: refused, never resolved to a winner. The request gets 409
    /// `instance_alias_conflict` naming both; every *other* id keeps routing.
    Conflict {
        /// The id as the client sent it (trimmed).
        id: String,
        /// Both claiming aliases, sorted.
        aliases: Vec<String>,
    },
    /// No instance declares it.
    Unknown,
}

/// The decision for one request's `model` field (section 4.1 precedence rows 2–7). Row 1 (the
/// `/i/<alias>/` path) never reaches here: the gateway answers it from [`RoutingMap::by_alias`]
/// and logs the route as `path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteOutcome {
    /// Route to this alias; `kind` says which row decided (for the access log).
    Instance { alias: String, kind: RouteKind },
    /// An explicit unknown id (two or more instances), or an empty id with two or more instances
    /// and no `default`: 404 `model_not_found` listing every known id.
    NotFound {
        /// The id the client named (empty when it named none).
        id: String,
        /// Every routed id in the map, in listing order.
        known: Vec<String>,
    },
    /// A duplicated id was named: 409 `instance_alias_conflict` naming both aliases.
    Conflict { id: String, aliases: Vec<String> },
    /// No instance at all: the gateway keeps its existing 503 `no_model_running`.
    NoInstances,
}

/// Which precedence row routed a request, recorded in the gateway access log (section 4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteKind {
    /// Row 2: `model` matched an id in the map.
    Id,
    /// Row 3: `model` was missing/empty/whitespace, so `default` answered (or the sole instance
    /// when there is no `default`).
    Default,
    /// Row 4: `model` was explicit and unknown, but exactly one instance exists (compatibility
    /// mode). An explicit name never falls back to `default` any other way.
    Compat,
}

impl RouteKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RouteKind::Id => "id",
            RouteKind::Default => "default",
            RouteKind::Compat => "compat",
        }
    }
}

/// The one routing map: every alias and `model_alias` in the library, keyed case-insensitively
/// on the trimmed id. Built from the definitions, swapped in one step; `/v1/models` and routing
/// read the same `Arc<RoutingMap>` snapshot, so they cannot disagree for even one request.
/// A duplicated id is dropped from the map (refused, never resolved to a winner) and reported
/// by [`RoutingMap::resolve`].
#[derive(Debug)]
pub struct RoutingMap {
    version: u64,
    /// Alias (as declared) → its ids, in alias order.
    entries: Vec<MapEntry>,
    /// Canonical id → index into `entries`. Duplicated ids are absent here.
    by_id: HashMap<String, usize>,
    /// Canonical id → every alias claiming it (more than one), sorted.
    duplicates: HashMap<String, Vec<String>>,
}

impl RoutingMap {
    /// Builds the map from definitions (any order; entries are sorted by alias). An id claimed
    /// by two different aliases appears in [`RoutingMap::duplicates`] and in no listing.
    pub fn build(definitions: &[Instance]) -> Self {
        Self::build_entries(
            definitions
                .iter()
                .map(|d| MapEntry {
                    alias: d.alias.clone(),
                    model_alias: d.model_alias.clone(),
                })
                .collect(),
            1,
        )
    }

    fn build_entries(mut entries: Vec<MapEntry>, version: u64) -> Self {
        entries.sort_by(|a, b| a.alias.cmp(&b.alias));
        entries.dedup_by(|a, b| a.alias.eq_ignore_ascii_case(&b.alias));
        let mut by_id: HashMap<String, usize> = HashMap::new();
        let mut duplicates: HashMap<String, Vec<String>> = HashMap::new();
        for (idx, e) in entries.iter().enumerate() {
            for id in e.ids() {
                let key = id_key(id);
                match by_id.get(&key) {
                    Some(&owner) if entries[owner].alias.eq_ignore_ascii_case(&e.alias) => {}
                    Some(&owner) => {
                        let taken = entries[owner].alias.clone();
                        by_id.remove(&key);
                        let both = duplicates.entry(key).or_default();
                        for a in [taken, e.alias.clone()] {
                            if !both.iter().any(|x| x.eq_ignore_ascii_case(&a)) {
                                both.push(a);
                            }
                        }
                        both.sort();
                    }
                    None => {
                        if duplicates.contains_key(&key) {
                            let both = duplicates.get_mut(&key).expect("checked above");
                            if !both.iter().any(|x| x.eq_ignore_ascii_case(&e.alias)) {
                                both.push(e.alias.clone());
                                both.sort();
                            }
                        } else {
                            by_id.insert(key, idx);
                        }
                    }
                }
            }
        }
        Self {
            version,
            entries,
            by_id,
            duplicates,
        }
    }

    /// This snapshot's number: it goes up on every rebuild, so a reader can tell the listing and
    /// the routing it took came from one object.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Every instance in the map, alias order.
    pub fn entries(&self) -> &[MapEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The entry declaring `alias` (case-insensitive), used by the `/i/<alias>/` path route.
    /// Path matching is by **alias**, exactly like the routing key: a `model_alias` is a `model`
    /// id, not a path segment (section 3).
    pub fn by_alias(&self, alias: &str) -> Option<&MapEntry> {
        let key = id_key(alias);
        self.entries.iter().find(|e| id_key(&e.alias) == key)
    }

    /// Whether an instance called `default` exists (its alias, case-insensitive).
    pub fn has_default(&self) -> bool {
        self.entries
            .iter()
            .any(|e| e.alias.eq_ignore_ascii_case("default"))
    }

    /// Resolves one `model` id (rule 2): the instance that declares it, a conflict when two
    /// records claim it, or unknown.
    pub fn resolve(&self, id: &str) -> IdResolution {
        let shown = id.trim().to_string();
        let key = id_key(id);
        if let Some(aliases) = self.duplicates.get(&key) {
            return IdResolution::Conflict {
                id: shown,
                aliases: aliases.clone(),
            };
        }
        match self.by_id.get(&key) {
            Some(&idx) => IdResolution::Found(self.entries[idx].alias.clone()),
            None => IdResolution::Unknown,
        }
    }

    /// Every routed id, in listing order (alias, then its `model_alias`, per instance).
    /// Duplicated ids are not listed (section 4.2); an engine's self-reported id is never here.
    pub fn known_ids(&self) -> Vec<String> {
        let mut out = Vec::new();
        for e in &self.entries {
            for id in e.ids() {
                if !self.duplicates.contains_key(&id_key(id)) {
                    out.push(id.to_string());
                }
            }
        }
        out
    }

    /// The full precedence for one request's `model` field (section 4.1 rows 2–7).
    pub fn route_model(&self, model: Option<&str>) -> RouteOutcome {
        let raw = model.unwrap_or("");
        let name = raw.trim();
        if name.is_empty() {
            // Row 3 / row 6 / row 7: empty means "whatever you have".
            if self.entries.is_empty() {
                return RouteOutcome::NoInstances;
            }
            if let Some(d) = self
                .entries
                .iter()
                .find(|e| e.alias.eq_ignore_ascii_case("default"))
            {
                return RouteOutcome::Instance {
                    alias: d.alias.clone(),
                    kind: RouteKind::Default,
                };
            }
            if self.entries.len() == 1 {
                return RouteOutcome::Instance {
                    alias: self.entries[0].alias.clone(),
                    kind: RouteKind::Default,
                };
            }
            return RouteOutcome::NotFound {
                id: String::new(),
                known: self.known_ids(),
            };
        }
        match self.resolve(name) {
            IdResolution::Found(alias) => RouteOutcome::Instance {
                alias,
                kind: RouteKind::Id,
            },
            IdResolution::Conflict { id, aliases } => RouteOutcome::Conflict { id, aliases },
            IdResolution::Unknown => {
                // Rows 4, 5, 7: an explicit name never falls back to `default`. With exactly
                // one instance it has one possible meaning (compatibility mode, logged as
                // such); with two or more it is the honest 404 with the list.
                if self.entries.is_empty() {
                    RouteOutcome::NoInstances
                } else if self.entries.len() == 1 {
                    RouteOutcome::Instance {
                        alias: self.entries[0].alias.clone(),
                        kind: RouteKind::Compat,
                    }
                } else {
                    RouteOutcome::NotFound {
                        id: name.to_string(),
                        known: self.known_ids(),
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The per-instance queue (section 5)
// ---------------------------------------------------------------------------------------------

/// Why a waiter left without the slot. Each maps to one gateway answer (section 5.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueRefusal {
    /// Four waiters already: refused at once. 429 `instance_busy` + `Retry-After: 5`.
    Busy,
    /// The wait ran out (`queue.wait_secs`) on a running instance. 429 `instance_busy`.
    WaitTimeout,
    /// The instance is stopping (or stopped under it): 503 `instance_stopping`, answered at
    /// once when the state changes, never discovered by a timeout.
    Stopping,
    /// The instance failed (or its start failed): 503 `instance_failed`, `detail` is the
    /// engine's own line, verbatim.
    Failed(String),
}

/// The queue's counters, one source for `/health`, `/plinth/v1/instances` and the access log
/// (section 5.2). `refused_total` counts refusals (busy, timeout, stopping, failed);
/// `cancelled_total` counts waiters their client abandoned.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct QueueSnapshot {
    /// The execution slot: 1 while a request runs, else 0.
    pub in_flight: u64,
    /// Requests waiting right now.
    pub queued: u64,
    pub refused_total: u64,
    pub cancelled_total: u64,
}

/// One admission decision (see [`InstanceQueue::try_admit`]).
enum TryAdmit {
    Slot,
    Waiting { id: u64, rx: tokio::sync::oneshot::Receiver<Wake> },
}

enum Wake {
    Granted,
    Stopping,
    Failed(String),
}

struct Waiter {
    id: u64,
    tx: tokio::sync::oneshot::Sender<Wake>,
}

#[derive(Default)]
struct QueueInner {
    /// The slot is taken (by the holder or by a granted waiter that has not claimed it yet).
    in_flight: bool,
    /// The ticket the slot was granted to and that has not claimed it yet, if any.
    granted_to: Option<u64>,
    waiters: VecDeque<Waiter>,
    next_id: u64,
    refused_total: u64,
    cancelled_total: u64,
    /// Set when the instance stops/fails: every waiter is answered at once and new arrivals
    /// fail fast until [`InstanceQueue::reset`] (the instance is `running` again).
    wall: Option<QueueRefusal>,
    /// Highest launch generation this queue has observed. A late event or refused stop of an
    /// older generation must not wall or reset a newer launch's queue.
    generation: u64,
}

/// One instance's queue: one execution slot, at most `waiters` FIFO waiters behind it
/// (section 5.1). Cheap to clone (`Arc` inside); the registry keeps one per alias and the
/// gateway borrows the same one per request.
///
/// Cancellation is structural: [`InstanceQueue::acquire`] guards the wait with a drop guard, so
/// a future dropped mid-wait (the client disconnected) removes its own entry in the same step —
/// no ghost waiter holds a later request behind an empty chair, and no slot is ever leaked by a
/// waiter that was granted but gone before it could claim.
#[derive(Clone)]
pub struct InstanceQueue {
    inner: Arc<std::sync::Mutex<QueueInner>>,
    max_waiters: usize,
    wait_secs: u64,
}

impl InstanceQueue {
    pub fn new(params: QueueParams) -> Self {
        Self {
            inner: Arc::new(std::sync::Mutex::new(QueueInner::default())),
            max_waiters: (params.waiters as usize).min(4),
            wait_secs: params.wait_secs.max(1),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, QueueInner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn snapshot(&self) -> QueueSnapshot {
        let g = self.lock();
        QueueSnapshot {
            in_flight: u64::from(g.in_flight),
            queued: g.waiters.len() as u64,
            refused_total: g.refused_total,
            cancelled_total: g.cancelled_total,
        }
    }

    /// The counters' refusal count (`busy` + timeout + stopping + failed), for diagnostics.
    pub fn refused_total(&self) -> u64 {
        self.lock().refused_total
    }

    /// Admits one request: the slot at once, a FIFO place behind it, or a refusal.
    ///
    /// The caller checks the instance state first (stopped/failed/stopping are answered from
    /// the state, not the queue); this method owns only the waiting. A granted caller holds the
    /// slot until the returned guard drops — the gateway holds it from admission to the end of
    /// the response stream, so a cancelled stream still releases the slot (through the guard).
    /// Admission decided synchronously under the lock (never held across an await: a
    /// `std::sync::MutexGuard` is not `Send`, and the caller's future must be).
    fn try_admit(&self) -> Result<TryAdmit, QueueRefusal> {
        let mut g = self.lock();
        if let Some(wall) = g.wall.clone() {
            g.refused_total += 1;
            return Err(wall);
        }
        if !g.in_flight && g.waiters.is_empty() && g.granted_to.is_none() {
            g.in_flight = true;
            return Ok(TryAdmit::Slot);
        }
        if g.waiters.len() >= self.max_waiters {
            g.refused_total += 1;
            return Err(QueueRefusal::Busy);
        }
        g.next_id += 1;
        let id = g.next_id;
        let (tx, rx) = tokio::sync::oneshot::channel();
        g.waiters.push_back(Waiter { id, tx });
        Ok(TryAdmit::Waiting { id, rx })
    }

    /// Claims a granted ticket synchronously (the wait has already resolved). If the wall went
    /// up in the same moment the grant raced the stop: fail fast, the slot dies with the wall.
    fn claim_granted(&self, id: u64) -> Result<(), QueueRefusal> {
        let mut g = self.lock();
        if let Some(wall) = g.wall.clone() {
            if g.granted_to == Some(id) {
                g.granted_to = None;
                g.in_flight = false;
            }
            g.refused_total += 1;
            return Err(wall);
        }
        if g.granted_to == Some(id) {
            g.granted_to = None;
        }
        Ok(())
    }

    /// Returns a timed-out waiter's place synchronously. If the release granted the slot to
    /// this ticket in the same moment (the wake is already in the channel), take it instead of
    /// leaking the slot — the same claim check as the granted path.
    fn timeout_wait(&self, id: u64, mut rx: tokio::sync::oneshot::Receiver<Wake>) -> Result<(), QueueRefusal> {
        let mut g = self.lock();
        if g.granted_to == Some(id) {
            match rx.try_recv() {
                Ok(Wake::Granted) => {
                    g.granted_to = None;
                    if let Some(wall) = g.wall.clone() {
                        g.in_flight = false;
                        g.refused_total += 1;
                        return Err(wall);
                    }
                    return Ok(());
                }
                _ => {
                    g.granted_to = None;
                    g.in_flight = false;
                }
            }
        } else if let Some(pos) = g.waiters.iter().position(|w| w.id == id) {
            let _ = g.waiters.remove(pos);
        }
        g.refused_total += 1;
        Err(QueueRefusal::WaitTimeout)
    }

    pub async fn acquire(&self) -> Result<QueuePermit, QueueRefusal> {
        let (id, rx) = match self.try_admit()? {
            TryAdmit::Slot => {
                return Ok(QueuePermit { queue: self.clone(), done: false });
            }
            TryAdmit::Waiting { id, rx } => (id, rx),
        };
        // The drop guard is what a cancelled waiter returns its place through: if this future
        // is dropped (client gone) the guard removes the entry in the same step.
        let mut guard = WaiterGuard { queue: self.clone(), id, armed: true };
        let wait = Duration::from_secs(self.wait_secs);
        let mut rx = rx;
        let woken = tokio::time::timeout(wait, &mut rx).await;
        match woken {
            Ok(Ok(Wake::Granted)) => {
                // The slot was granted to this ticket in `release` (in_flight stayed true).
                guard.armed = false;
                self.claim_granted(id)?;
                Ok(QueuePermit { queue: self.clone(), done: false })
            }
            Ok(Ok(Wake::Stopping)) => {
                guard.armed = false;
                Err(QueueRefusal::Stopping)
            }
            Ok(Ok(Wake::Failed(line))) => {
                guard.armed = false;
                Err(QueueRefusal::Failed(line))
            }
            Ok(Err(_)) => {
                // The sender was dropped with the queue (fail_all drains with a wake, so a
                // closed channel here means the entry vanished): treat as a refusal to retry.
                guard.armed = false;
                self.lock().refused_total += 1;
                Err(QueueRefusal::Busy)
            }
            Err(_elapsed) => {
                guard.armed = false;
                self.timeout_wait(id, rx)?;
                Ok(QueuePermit { queue: self.clone(), done: false })
            }
        }
    }

    /// Fails every waiter at once and walls the queue until [`InstanceQueue::reset`]: the
    /// state-change answer (section 5.2), never a timeout the client waits out. A request
    /// holding the slot is never touched — it runs to completion.
    pub fn fail_all(&self, refusal: QueueRefusal) {
        self.fail_all_with(None, refusal);
    }

    /// Generation-scoped wall: a state event of an older launch must not wall the queue of a
    /// newer one. Returns whether the wall was applied.
    pub fn fail_all_for(&self, generation: u64, refusal: QueueRefusal) -> bool {
        self.fail_all_with(Some(generation), refusal)
    }

    fn fail_all_with(&self, generation: Option<u64>, refusal: QueueRefusal) -> bool {
        let mut g = self.lock();
        if let Some(generation) = generation {
            if generation < g.generation {
                return false;
            }
            g.generation = generation;
        }
        g.wall = Some(refusal.clone());
        // A granted-but-unclaimed ticket is woken through the wall check on its claim; free
        // its would-be slot here so the counters tell the truth while it unwinds.
        if g.granted_to.is_some() {
            g.granted_to = None;
            g.in_flight = false;
        }
        let drained: Vec<Waiter> = g.waiters.drain(..).collect();
        g.refused_total += drained.len() as u64;
        drop(g);
        for w in drained {
            let wake = match &refusal {
                QueueRefusal::Stopping | QueueRefusal::Busy | QueueRefusal::WaitTimeout => {
                    Wake::Stopping
                }
                QueueRefusal::Failed(line) => Wake::Failed(line.clone()),
            };
            let _ = w.tx.send(wake);
        }
        true
    }

    /// Lifts the wall (the instance is `running` again): new arrivals queue normally.
    pub fn reset(&self) {
        self.lock().wall = None;
    }

    /// Lifts the wall for a newer launch generation. A late `Running`/`Starting` event of an
    /// older generation cannot lift a newer launch's wall or rewind its generation, and a late
    /// same-generation `Running` event cannot lift the `Stopping` wall of a stop whose cleanup is
    /// still in progress.
    pub fn reset_for(&self, generation: u64) {
        let mut g = self.lock();
        if generation > g.generation {
            g.generation = generation;
            g.wall = None;
        } else if generation == g.generation && !matches!(g.wall, Some(QueueRefusal::Stopping)) {
            g.wall = None;
        }
    }

    /// The wall's refusal, if the queue is currently failing fast.
    pub fn wall(&self) -> Option<QueueRefusal> {
        self.lock().wall.clone()
    }

    /// Hands the freed slot to the head waiter (FIFO), skipping any whose receiver is gone.
    /// Caller holds the lock (a `std` mutex guard passed in to keep one critical section).
    fn grant_next_locked(&self, g: &mut QueueInner) {
        if g.wall.is_some() {
            g.in_flight = false;
            return;
        }
        while let Some(w) = g.waiters.pop_front() {
            if w.tx.send(Wake::Granted).is_ok() {
                g.in_flight = true;
                g.granted_to = Some(w.id);
                return;
            }
            // Receiver gone: its drop guard already counted the cancellation.
        }
        g.in_flight = false;
    }
}

/// Removes one waiter's entry when the waiting future is dropped (the client disconnected).
/// Armed only while waiting: every exit path of `acquire` disarms it first, so a resolved wait
/// never double-counts.
struct WaiterGuard {
    queue: InstanceQueue,
    id: u64,
    armed: bool,
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut g = self.queue.lock();
        if let Some(pos) = g.waiters.iter().position(|w| w.id == self.id) {
            let _ = g.waiters.remove(pos);
            g.cancelled_total += 1;
        } else if g.granted_to == Some(self.id) {
            // Granted but gone before it could claim: give the slot onward in the same step.
            g.granted_to = None;
            self.queue.grant_next_locked(&mut g);
            g.cancelled_total += 1;
        }
    }
}

/// The execution slot, held from admission to the end of the response. Dropping it (normal end
/// or a cancelled stream) grants the head waiter in the same step.
pub struct QueuePermit {
    queue: InstanceQueue,
    done: bool,
}

impl QueuePermit {
    /// Releases the slot now instead of at drop (the gateway does this when the upstream body
    /// is fully streamed; drop does it in every other case).
    pub fn release(mut self) {
        self.finish();
        self.done = true;
    }

    fn finish(&mut self) {
        if self.done {
            return;
        }
        self.done = true;
        let mut g = self.queue.lock();
        self.queue.grant_next_locked(&mut g);
    }
}

impl Drop for QueuePermit {
    fn drop(&mut self) {
        self.finish();
    }
}

// ---------------------------------------------------------------------------------------------
// The registry
// ---------------------------------------------------------------------------------------------

/// Whether two snapshots name the same launch configuration: every semantic field that decides
/// what a start runs, while diagnostics (`port`, `last_run`, `last_exit`) and timestamps written
/// by this instance's own stop/exit are ignored.
pub fn same_launch_definition(a: &Instance, b: &Instance) -> bool {
    a.schema == b.schema
        && a.alias == b.alias
        && a.model_alias == b.model_alias
        && a.engine == b.engine
        && a.model == b.model
        && a.launch == b.launch
        && a.auto_load == b.auto_load
        && a.keep_warm == b.keep_warm
        && a.restart == b.restart
        && a.queue == b.queue
}

/// What a start needs from the caller (see the module doc): the concrete engine value and the
/// port-free prepared plan for this launch. `locks` are the model's occupancy locks, taken by
/// the caller before the start as the runner requires.
pub struct InstanceStart<'a> {
    pub engine: Arc<dyn Engine>,
    pub prepared: &'a Prepared,
    pub preset: &'a Preset,
    pub hw: &'a HardwareFacts,
    pub locks: Vec<crate::runner::FileLock>,
    pub ready_timeout: Option<Duration>,
    pub poll_interval: Option<Duration>,
}

/// One alias's live state: its definition, its one runner, its queue, and the engine value +
/// spec of the launch it is running (kept so `stop` performs the engine's graceful plan).
struct Entry {
    // A workbench launch has no schema-one file. It can only be launched with its
    // approved plan, by the host that registered it. Never write through this alias.
    session: Option<std::sync::Weak<()>>,
    definition: std::sync::RwLock<Instance>,
    runner: Arc<InstanceRunner>,
    queue: InstanceQueue,
    started: std::sync::Mutex<Option<Started>>,
    /// Serializes a start with removal. The runner only says `starting` after its own launch
    /// work begins, while the registry can spend a long time hashing the model before that; a
    /// remove answered in that window would otherwise delete the record and leave the launch
    /// running with no registry entry through which to stop it.
    lifecycle: Mutex<()>,
}

struct Started {
    context: Option<u32>,
    engine: Arc<dyn Engine>,
    spec: LaunchSpec,
    /// The runner launch generation this spec actually started. A crash relaunch advances the
    /// runner generation without a new `start_checked`; the older spec then reads as stale and
    /// is never presented as the new launch's configuration.
    generation: u64,
    /// Typed settings projected once from this spec and the started launch options.
    bench_settings: serde_json::Value,
}

impl Entry {
    fn new(
        definition: Instance,
        library: Library,
        ports: Arc<PortRegistry>,
    ) -> Result<Self, ManageError> {
        let runner = InstanceRunner::new(definition.alias.clone(), library, ports)
            .map_err(|f| mem_err(400, Code::InstanceInvalid, f.detail().to_string()))?;
        let runner = Arc::new(runner);
        let queue = InstanceQueue::new(definition.queue);
        // Subscribe before any start can happen, so the queue learns about crashes and
        // restarts from the runner's own events (a stop is failed explicitly by `stop`).
        let mut events = runner.subscribe();
        let q = queue.clone();
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(RunnerEvent::Crashed { view }) => {
                        let line = view.last_exit_line.clone().unwrap_or_default();
                        q.fail_all_for(view.generation, QueueRefusal::Failed(line));
                    }
                    Ok(RunnerEvent::CleanupStuck { view }) => {
                        if view.state == RunnerState::Stopping {
                            // A requested stop whose cleanup is stuck stays `Stopping`: the
                            // exact loader/stopping wall must not be overwritten by a failed wall.
                            q.fail_all_for(view.generation, QueueRefusal::Stopping);
                        } else {
                            let line = view.last_exit_line.clone().unwrap_or_else(|| {
                                "the previous launch's processes have not exited yet".to_string()
                            });
                            q.fail_all_for(view.generation, QueueRefusal::Failed(line));
                        }
                    }
                    // A start lifts the wall a previous stop put up: requests that arrive while the
                    // instance is `starting` queue behind that start (section 4.4), they are not
                    // answered with the state of the launch that ended before it. The event's own
                    // generation keeps a late old start/stop from changing the newer launch's queue.
                    Ok(RunnerEvent::Starting { view }) => q.reset_for(view.generation),
                    Ok(RunnerEvent::Running { view }) => q.reset_for(view.generation),
                    Ok(RunnerEvent::Stopped { view }) => {
                        q.fail_all_for(view.generation, QueueRefusal::Stopping);
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        Ok(Self {
            session: None,
            definition: std::sync::RwLock::new(definition),
            runner,
            queue,
            started: std::sync::Mutex::new(None),
            lifecycle: Mutex::new(()),
        })
    }

    fn definition(&self) -> Instance {
        self.definition
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn set_definition(&self, def: Instance) {
        *self.definition.write().unwrap_or_else(|p| p.into_inner()) = def;
    }

    fn busy(&self) -> bool {
        let v = self.runner.view();
        v.cleanup_stuck
            || v.pid.is_some()
            || matches!(
                v.state,
                RunnerState::Running | RunnerState::Starting | RunnerState::Stopping
            )
    }

    fn started(&self) -> Option<Started> {
        self.started
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map(|s| Started {
                context: s.context,
                engine: s.engine.clone(),
                spec: s.spec.clone(),
                generation: s.generation,
                bench_settings: s.bench_settings.clone(),
            })
    }
}

/// A registry listing row: the definition, the runner's live view and the queue snapshot.
#[derive(Debug, Clone)]
pub struct RegistryInstance {
    pub definition: Instance,
    pub view: InstanceView,
    pub queue: QueueSnapshot,
}

/// Alias → runner, owned by the host (see the module doc). Clones share one registry.
#[derive(Clone)]
pub struct InstanceRegistry {
    inner: Arc<RegistryInner>,
}

struct RegistryInner {
    store: InstanceStore,
    library: Library,
    ports: Arc<PortRegistry>,
    /// Alias (lowercase key) → entry. Held only for map/entry bookkeeping, never across a
    /// launch (section 8: one instance's load must not block another's stop).
    entries: Mutex<BTreeMap<String, Arc<Entry>>>,
    /// The one routing map snapshot both the listing and routing read.
    map: RwLock<Arc<RoutingMap>>,
    map_version: std::sync::atomic::AtomicU64,
    /// File fingerprints (`len`, mtime) the map was built from, for the §4.1 visibility guard:
    /// `refresh` stats the folder and re-reads only when a stat differs.
    fingerprints: std::sync::Mutex<BTreeMap<PathBuf, (u64, Option<SystemTime>)>>,
}

type Fingerprints = BTreeMap<PathBuf, (u64, Option<SystemTime>)>;

impl InstanceRegistry {
    /// Opens the registry on `store`'s library: loads every valid definition, creates its
    /// runner (stopped — nothing is started here), and builds the first routing map. A file
    /// that cannot be read is left untouched and unrouted (section 1.5); every other alias
    /// loads.
    pub fn new(store: InstanceStore, ports: Arc<PortRegistry>) -> Self {
        let library = store.library().clone();
        let listed = store.list();
        let mut entries = BTreeMap::new();
        for def in &listed.instances {
            if let Ok(e) = Entry::new(def.clone(), library.clone(), ports.clone()) {
                entries.insert(def.alias.to_ascii_lowercase(), Arc::new(e));
            }
        }
        let map = RoutingMap::build(&listed.instances);
        let inner = Arc::new(RegistryInner {
            fingerprints: std::sync::Mutex::new(Self::stat_fingerprints(store.dir())),
            store,
            library,
            ports,
            entries: Mutex::new(entries),
            map: RwLock::new(Arc::new(map)),
            map_version: std::sync::atomic::AtomicU64::new(1),
        });
        Self { inner }
    }

    pub(crate) fn same_registry(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    pub fn library(&self) -> &Library {
        &self.inner.library
    }

    pub fn store(&self) -> &InstanceStore {
        &self.inner.store
    }

    /// The current routing map snapshot. One object serves `/v1/models` and routing; a rebuild
    /// swaps the whole `Arc` in one step, so no reader ever sees half of an edit (section 4.1).
    pub async fn snapshot(&self) -> Arc<RoutingMap> {
        self.inner.map.read().await.clone()
    }

    /// The map's version (goes up on every rebuild).
    pub async fn map_version(&self) -> u64 {
        self.snapshot().await.version
    }

    async fn entry(&self, alias: &str) -> Option<Arc<Entry>> {
        let key = alias.trim().to_ascii_lowercase();
        self.inner.entries.lock().await.get(&key).cloned()
    }

    /// Only the current workbench generation may release its own explicit model id.
    /// Check every other claim before the caller stops it. Registration checks again.
    pub async fn replaces_workbench(
        &self, owner: &super::GatewayLock, old: &crate::host::AdoptedRun, next: &Instance,
    ) -> bool {
        let Some(id) = next.model_alias.as_deref() else { return false };
        let entries = self.inner.entries.lock().await;
        let Some(entry) = entries.get(&old.alias) else { return false };
        let current = entry.definition();
        if !entry.session.as_ref().is_some_and(|s| s.ptr_eq(&Arc::downgrade(&owner.epoch)))
            || old.runner_token() != entry.runner.token() || !entry.runner.is_published()
            || current.model.library_id != next.model.library_id
            || current.model_alias.as_deref().map(id_key) != Some(id_key(id))
            || self.store().exists(&next.alias) || next.validate().is_err()
        {
            return false;
        }
        let claimed = super::claimed_ids(next);
        !self.snapshot().await.entries().iter().filter(|e| e.alias != old.alias)
            .flat_map(MapEntry::ids).any(|id| claimed.iter().any(|want| id_key(id) == id_key(want)))
    }

    /// Register a temporary route without creating, modifying or removing a preset.
    /// The caller supplies a fully resolved local llama.cpp plan, never a disk receipt.
    pub async fn register_workbench(
        &self, owner: &super::GatewayLock, def: Instance,
    ) -> Result<RunnerToken, ManageError> {
        def.validate().map_err(|s| mem_err(400, Code::InstanceInvalid, s))?;
        if owner.path() != super::gateway_lock::path(self.library())
            || def.engine.id != crate::EngineId::LlamaCpp || !def.engine.has_build_selected()
            || def.model.sha256.is_none()
            || !def.alias.starts_with("workbench-")
            || def.auto_load != super::AutoLoad::Deny || def.restart != Default::default()
        {
            return Err(mem_err(409, Code::InstanceInvalid, "invalid workbench launch"));
        }
        let mut entries = self.inner.entries.lock().await;
        let key = def.alias.clone();
        let conflict = || mem_err(409, Code::InstanceAliasConflict, "workbench alias is taken");
        let map = self.snapshot().await;
        if entries.contains_key(&key) || self.store().exists(&key)
            || map.resolve(&key) != IdResolution::Unknown
        {
            return Err(conflict());
        }
        // Changing settings changes the hashed route. Only a unique explicit model
        // id can connect it to a failed launch in this gateway session.
        let stale = match def.model_alias.as_deref().map(|id| map.resolve(id)) {
            None | Some(IdResolution::Unknown) => None,
            Some(IdResolution::Conflict { .. }) => return Err(conflict()),
            Some(IdResolution::Found(alias)) => {
                let old = entries.get(&alias).ok_or_else(conflict)?.clone();
                let prior = old.definition();
                if !old.session.as_ref().is_some_and(|s| s.ptr_eq(&Arc::downgrade(&owner.epoch)))
                    || prior.model.library_id != def.model.library_id
                    || prior.model.sha256 != def.model.sha256
                    || prior.model_alias.as_deref().map(id_key) != def.model_alias.as_deref().map(id_key)
                {
                    return Err(conflict());
                }
                Some((alias, old))
            }
        };
        let mut entry = Entry::new(def, self.inner.library.clone(), self.inner.ports.clone())?;
        entry.session = Some(std::sync::Arc::downgrade(&owner.epoch));
        let token = entry.runner.token();
        // Keep the map locked from lookup through replacement. A pending start
        // holds lifecycle or will recheck membership before touching the runner.
        if let Some((alias, old)) = stale {
            let _guard = old.lifecycle.try_lock().map_err(|_| conflict())?;
            if !old.runner.failed_and_cleaned() {
                return Err(conflict());
            }
            old.queue.fail_all(QueueRefusal::Stopping);
            self.store().publications.retire(&old.runner);
            entries.remove(&alias);
        }
        entries.insert(key, Arc::new(entry));
        self.rebuild_map_locked(&entries).await;
        Ok(token)
    }

    pub async fn is_workbench(&self, alias: &str) -> bool {
        self.entry(alias).await.is_some_and(|e| e.session.is_some())
    }

    /// Retire only our idle slot. A successor or failed stop keeps its route.
    pub async fn retire_workbench(&self, alias: &str, token: RunnerToken) {
        let mut entries = self.inner.entries.lock().await;
        let key = alias.trim().to_ascii_lowercase();
        let Some(entry) = entries.get(&key).cloned() else { return };
        let Ok(_guard) = entry.lifecycle.try_lock() else { return };
        if entry.session.is_none() || entry.runner.token() != token || entry.busy() {
            return;
        }
        entry.queue.fail_all(QueueRefusal::Stopping);
        self.store().publications.retire(&entry.runner);
        entries.remove(&key);
        self.rebuild_map_locked(&entries).await;
    }

    /// The actual command captured when this runner published, for desktop diagnostics.
    pub async fn published_spec(&self, alias: &str, token: RunnerToken) -> Option<LaunchSpec> {
        let entry = self.entry(alias).await?;
        let _guard = entry.lifecycle.lock().await;
        let (view, current) = entry.runner.view_with_token();
        (current == token && view.is_published()).then(|| entry.started().map(|s| s.spec))?
    }

    /// A busy or detached entry cannot confirm a plan. Avoid holding the map over disk I/O.
    pub(super) fn with_current_plan(
        &self,
        expected: &Instance,
        spec: &LaunchSpec,
        consume: impl FnOnce(&Arc<InstanceRunner>) -> Option<()>,
    ) -> Option<()> {
        let entries = self.inner.entries.try_lock().ok()?;
        let entry = entries.get(&expected.alias.to_ascii_lowercase())?.clone();
        let _lifecycle = entry.lifecycle.try_lock().ok()?;
        drop(entries);
        if entry.definition() != *expected || entry.started()?.spec != *spec {
            return None;
        }
        consume(&entry.runner)
    }

    /// Use the published launch, never an edited definition for the next launch.
    pub(crate) async fn launch_context(&self, alias: &str, port: u16) -> Option<u32> {
        let entry = self.entry(alias).await?;
        let started = entry.started.lock().unwrap_or_else(|p| p.into_inner());
        let run = started.as_ref()?;
        run.context.filter(|n| *n > 0 && run.spec.endpoint.port == port)
    }

    /// Typed standard-benchmark settings for the exact runner identity and launch generation
    /// that is published now. The value was projected from `Entry.started.spec` (and the options
    /// that started it) when that generation was recorded. A newer/relaunched generation, a
    /// stopped or replaced runner, a different port or a non-llama/custom launch returns `None`
    /// so the caller reports missing metadata instead of borrowing a stale preset.
    pub async fn started_bench_settings(
        &self,
        alias: &str,
        expected: RunnerToken,
        port: u16,
    ) -> Option<serde_json::Value> {
        let entry = self.entry(alias).await?;
        let (view, token) = entry.runner.view_with_token();
        if token != expected || !view.is_published() || view.port != Some(port) {
            return None;
        }
        let started = entry.started.lock().unwrap_or_else(|p| p.into_inner());
        let run = started.as_ref()?;
        if run.generation != expected.generation || run.spec.endpoint.port != port {
            return None;
        }
        (!run.bench_settings.is_null()).then(|| run.bench_settings.clone())
    }

    /// The runner handle for `alias` (case-insensitive), to forward to and to read state from.
    pub async fn runner_handle(&self, alias: &str) -> Option<Arc<InstanceRunner>> {
        self.entry(alias).await.map(|e| e.runner.clone())
    }

    /// The queue of `alias`, for the gateway's admission.
    pub async fn queue_handle(&self, alias: &str) -> Option<InstanceQueue> {
        self.entry(alias).await.map(|e| e.queue.clone())
    }

    /// The definition, live view and queue of one alias.
    pub async fn get(&self, alias: &str) -> Option<RegistryInstance> {
        let e = self.entry(alias).await?;
        Some(RegistryInstance {
            definition: e.definition(),
            view: e.runner.view(),
            queue: e.queue.snapshot(),
        })
    }

    /// Every instance, alias order: definition + state + queue.
    pub async fn list(&self) -> Vec<RegistryInstance> {
        let entries: Vec<Arc<Entry>> = self.inner.entries.lock().await.values().cloned().collect();
        let mut out: Vec<RegistryInstance> = entries
            .iter()
            .map(|e| RegistryInstance {
                definition: e.definition(),
                view: e.runner.view(),
                queue: e.queue.snapshot(),
            })
            .collect();
        out.sort_by(|a, b| a.definition.alias.cmp(&b.definition.alias));
        out
    }

    /// The port `alias`'s published launch listens on, if it is running.
    pub async fn published_port(&self, alias: &str) -> Option<u16> {
        let e = self.entry(alias).await?;
        let v = e.runner.view();
        v.is_published().then_some(v.port).flatten()
    }

    /// Creates a definition and its runner, rebuilds the routing map, and only then answers —
    /// the read-your-writes acknowledgement of section 4.1. A duplicate alias or `model_alias`
    /// is `instance_alias_conflict`; an invalid definition is `instance_invalid` (both from the
    /// store, under its write lock).
    pub async fn create(&self, definition: Instance) -> Result<Instance, ManageError> {
        let alias_key = definition.alias.trim().to_ascii_lowercase();
        let mut entries = self.inner.entries.lock().await;
        if entries.contains_key(&alias_key) {
            let other = entries[&alias_key].definition().alias;
            return Err(mem_err(
                409,
                Code::InstanceAliasConflict,
                format!(
                    "the name {:?} is already used by instance {other:?}; choose a different name",
                    definition.alias
                ),
            )
            .with("alias", definition.alias.clone())
            .with("other", other));
        }
        if entries.values().any(|e| e.session.is_some() &&
            super::claimed_ids(&e.definition()).iter().any(|id|
                super::claimed_ids(&definition).iter().any(|wanted| id_key(id) == id_key(wanted)))) {
            return Err(mem_err(409, Code::InstanceAliasConflict, "a workbench launch already uses this id"));
        }
        // The store's write lock makes the conflict check and the write one act across
        // processes; the registry lock above makes it one act inside this process.
        self.inner.store.put(&definition)?;
        let stored = self.inner.store.get(&definition.alias)?;
        let entry = Entry::new(
            stored.clone(),
            self.inner.library.clone(),
            self.inner.ports.clone(),
        )?;
        entries.insert(stored.alias.to_ascii_lowercase(), Arc::new(entry));
        self.rebuild_map_locked(&entries).await;
        self.refresh_fingerprints().await;
        Ok(stored)
    }

    /// Changes which installed build an instance runs (`POST /plinth/v1/instances/<alias>/engine`):
    /// pins `engine` or makes the record follow the active build. Only a stopped instance may be
    /// changed (409 `instance_running` otherwise): the process that is running keeps the build it
    /// started with, and a definition that changed under it would make configured and actual
    /// disagree. The write goes through the store, under its lock, and the entries are updated
    /// before this answers; ids and the routing map are unchanged by a build choice.
    pub async fn set_engine(&self, alias: &str, engine: EngineRef) -> Result<Instance, ManageError> {
        let key = alias.trim().to_ascii_lowercase();
        let entries = self.inner.entries.lock().await;
        let Some(entry) = entries.get(&key).cloned() else {
            return Err(mem_err(
                404,
                Code::InstanceUnknown,
                format!("there is no instance called {alias:?}"),
            )
            .with("alias", alias.to_string()));
        };
        // The same lifecycle guard as `remove`: a start that has not reached the runner yet still
        // owns this definition, and changing it underneath that start is not safe.
        let _lifecycle = match entry.lifecycle.try_lock() {
            Ok(guard) => guard,
            Err(_) => {
                return Err(mem_err(
                    409,
                    Code::InstanceRunning,
                    format!(
                        "instance {:?} is starting; wait for the start to finish or fail before choosing its build",
                        entry.definition().alias
                    ),
                )
                .with("alias", entry.definition().alias)
                .with("state", "starting".to_string()));
            }
        };
        let view = entry.runner.view();
        if entry.busy() {
            return Err(mem_err(
                409,
                Code::InstanceRunning,
                format!(
                    "instance {:?} is {}; stop it before choosing another build (the running process keeps the build it started with)",
                    entry.definition().alias,
                    view.state.as_str()
                ),
            )
            .with("alias", entry.definition().alias)
            .with("state", view.state.as_str().to_string()));
        }
        if entry.session.is_some() {
            return Err(mem_err(409, Code::InstanceInvalid, "workbench launches have no saved pin"));
        }
        let mut def = self.inner.store.get(&entry.definition().alias)?;
        if def.engine.id != engine.id {
            return Err(mem_err(
                400,
                Code::InstanceInvalid,
                format!(
                    "instance {:?} runs {}; this command chooses a build of that engine, it does not change the engine",
                    def.alias,
                    def.engine.id.label()
                ),
            )
            .with("alias", def.alias.clone())
            .with("engine", def.engine.id.as_str()));
        }
        def.engine = engine;
        self.inner.store.put(&def)?;
        let stored = self.inner.store.get(&def.alias)?;
        entry.set_definition(stored.clone());
        drop(_lifecycle);
        drop(entry);
        drop(entries);
        // The write is now on disk: refresh the fingerprints so the next `refresh` does not
        // re-read this same change (a running instance's definition is never replaced under it).
        self.refresh_fingerprints().await;
        Ok(stored)
    }

    /// Removes a definition and its map ids. Refused (409 `instance_running`) while the
    /// instance is running, starting or stopping: Plinth never stops an instance to remove it.
    pub async fn remove(&self, alias: &str) -> Result<(), ManageError> {
        let key = alias.trim().to_ascii_lowercase();
        let mut entries = self.inner.entries.lock().await;
        let Some(entry) = entries.get(&key).cloned() else {
            return Err(mem_err(
                404,
                Code::InstanceUnknown,
                format!("there is no instance called {alias:?}"),
            )
            .with("alias", alias.to_string()));
        };
        // A start owns the lifecycle from the registry's identity check until the publish gate
        // has answered. During most of that time the runner can still say `stopped` (nothing has
        // been spawned yet), so the state check alone is not enough: refusing here is what keeps
        // a remove from deleting the record underneath that start.
        let _lifecycle = match entry.lifecycle.try_lock() {
            Ok(guard) => guard,
            Err(_) => {
                return Err(mem_err(
                    409,
                    Code::InstanceRunning,
                    format!(
                        "instance {:?} is starting; wait for the start to finish or fail before removing it",
                        entry.definition().alias,
                    ),
                )
                .with("alias", entry.definition().alias)
                .with("state", "starting".to_string()));
            }
        };
        let view = entry.runner.view();
        if entry.busy() {
            let state = view.state;
            let detail = if matches!(
                state,
                RunnerState::Running | RunnerState::Starting | RunnerState::Stopping
            ) {
                format!(
                    "instance {:?} is {state}; stop it before removing it (Plinth never stops an instance to delete it)",
                    entry.definition().alias,
                    state = state.as_str()
                )
            } else {
                format!(
                    "instance {:?} is {state} but its launch cleanup or crash restart is still in progress; wait for that lifecycle work to finish before removing it (Plinth never stops an instance to delete it)",
                    entry.definition().alias,
                    state = state.as_str()
                )
            };
            return Err(mem_err(409, Code::InstanceRunning, detail)
                .with("alias", entry.definition().alias)
                .with("state", state.as_str().to_string()));
        }
        entry.queue.fail_all(QueueRefusal::Stopping);
        if entry.session.is_none() {
            self.inner.store.remove(&entry.definition().alias)?;
        }
        entries.remove(&key);
        self.rebuild_map_locked(&entries).await;
        self.refresh_fingerprints().await;
        Ok(())
    }

    /// Starts `alias` through its runner and waits for the publish gate. The registry lock is
    /// not held across the launch. On success the engine value and spec are kept for `stop`,
    /// the queue's wall is lifted, and the definition's diagnostics (`port`, `last_run`) are
    /// written back best-effort. On failure the queue is failed fast with the engine's words.
    ///
    /// **Before anything is started**, section 1.3's identity check runs: the record's
    /// `model.sha256` decides which file this instance may run (the store blob, else the library
    /// file checked against the digest record, else one hashing pass). A file whose content is not
    /// that hash is the structural block `instance_model_mismatch`, shown with both digests
    /// (section 9, invariant 5) — nothing is started and nothing is rewritten. A record written
    /// with `--no-hash` (`model.sha256: null`) has its first hash written back here, under the
    /// store's write lock, and is enforced from then on. The hashing pass is off the async
    /// threads: a 30 GB file is read on a blocking thread, never on a worker that answers requests.
    pub async fn start(
        &self,
        alias: &str,
        args: InstanceStart<'_>,
    ) -> Result<RunnerOutcome, ManageError> {
        self.start_checked(alias, args, None).await
    }

    pub(super) async fn start_checked(
        &self,
        alias: &str,
        args: InstanceStart<'_>,
        expected: Option<&Instance>,
    ) -> Result<RunnerOutcome, ManageError> {
        self.start_with_plan(alias, args, expected, None, None)
            .await
            .map(|(outcome, _)| outcome)
    }

    pub(super) async fn start_with_plan(
        &self,
        alias: &str,
        args: InstanceStart<'_>,
        expected: Option<&Instance>,
        plan: Option<Definition>,
        session: Option<RunnerToken>,
    ) -> Result<(RunnerOutcome, Option<PublishedLaunch>), ManageError> {
        let Some(entry) = self.entry(alias).await else {
            return Err(mem_err(
                404,
                Code::InstanceUnknown,
                format!("there is no instance called {alias:?}"),
            )
            .with("alias", alias.to_string()));
        };
        // Removal takes the same lock non-blocking. Whoever gets it first wins: a start already
        // inside this section is reported as `starting` to remove, and a start that loses the race
        // re-checks below that its entry is still the registry's entry before touching the model.
        let _lifecycle = entry.lifecycle.lock().await;
        if !self
            .entry(alias)
            .await
            .is_some_and(|current| Arc::ptr_eq(&current, &entry))
        {
            return Err(mem_err(
                404,
                Code::InstanceUnknown,
                format!("there is no instance called {alias:?}"),
            )
            .with("alias", alias.to_string()));
        }
        if entry.session.is_some() != session.is_some()
            || session.is_some_and(|t| t != entry.runner.token())
            || entry.session.as_ref().is_some_and(|s| s.upgrade().is_none() || plan.is_none())
        {
            return Err(mem_err(409, Code::InstanceInvalid, "workbench launch changed"));
        }
        let mut definition = entry.definition();
        // Preparation happens outside the lifecycle lock. Never launch stale prepared
        // arguments after another request has edited the definition in the meantime. Its own
        // stop/exit diagnostics (`port`, `last_run`, `last_exit`, timestamps) are not edits of
        // the launch definition and must not fail a restart after the old run was stopped.
        if expected.is_some_and(|snapshot| !same_launch_definition(snapshot, &definition)) {
            return Err(mem_err(409, Code::InstanceInvalid,
                format!("instance {alias:?} changed during preparation; retry the start"))
                .with("alias", alias.to_string()));
        }
        // Even a host that tolerates diagnostic changes while preparing
        // must not transfer the approved plan to a recreated alias.
        if plan
            .as_ref()
            .is_some_and(|p| p.instance().created_at != definition.created_at)
        {
            return Err(mem_err(409, Code::InstanceInvalid, "instance was replaced"));
        }
        // Section 1.3 before anything else: which file may this instance run, and is its content
        // the recorded hash? A mismatch is answered here, with both digests, and nothing starts.
        let identity = self.model_identity(&definition).await?;
        if identity.needs_record {
            // The one exception of section 1.3: a `--no-hash` record gets the hash of the file it
            // resolved, written into the record under the store's write lock. From then on a
            // replaced file is a mismatch, not a new model.
            definition = self.inner.store.update_current(&definition, |disk| {
                disk.model.sha256 = Some(identity.sha256.clone());
            })?;
            entry.set_definition(definition.clone());
        }
        let mut req = LaunchRequest::new(
            args.engine.clone(),
            args.prepared,
            args.preset,
            args.hw,
            args.locks,
            args.engine.manifest().engine_id.as_str().to_string(),
        );
        req.ready_timeout = args.ready_timeout;
        req.poll_interval = args.poll_interval;
        req.restart = definition.restart.clone();
        let mut spawned = None;
        let outcome = entry.runner.start_captured(req, &mut spawned).await;
        let store = &self.inner.store;
        match (outcome.published, outcome.port) {
            (true, Some(port)) => {
                let Some((generation, spec)) = spawned else {
                    // Idempotent return or joined restart. Keep the real stop
                    // spec, context, queue and on-disk diagnostics untouched.
                    let receipt = plan
                        .map(|p| PublishedLaunch::reuse(store, &entry.runner, &outcome, p))
                        .transpose()?;
                    return Ok((outcome, receipt));
                };
                // Bind settings to the captured launch, even if a restart raced publication.
                let view = entry.runner.view();
                let bench_settings = if view.generation == generation
                    && view.is_published()
                    && view.port == Some(port)
                {
                    crate::bench::launch_settings_contract(&spec, &args.prepared.options)
                } else {
                    serde_json::Value::Null
                };
                *entry.started.lock().unwrap_or_else(|p| p.into_inner()) = Some(Started {
                    context: args.prepared.options.context,
                    engine: args.engine.clone(),
                    spec,
                    generation,
                    bench_settings,
                });
                entry.queue.reset_for(entry.runner.view().generation);
                let recorded = self.write_back_diagnostics(&entry, &definition, &outcome);
                let receipt = plan.map(|p| {
                    PublishedLaunch::bind(store, &entry.runner, &outcome, generation, p, recorded, entry.session.clone(), args.hw)
                });
                Ok((outcome, receipt))
            }
            _ => {
                let line = outcome
                    .error
                    .as_ref()
                    .map(|f| f.detail().to_string())
                    .unwrap_or_default();
                entry.queue.fail_all(QueueRefusal::Failed(line));
                // A failed start leaves its own diagnostics on the record, exactly as a crash
                // leaves its last line: `instance show`/`list` can say why even when the run
                // folder is gone, instead of an empty `last_exit`.
                self.write_back_failure(&entry, &definition, &outcome);
                if session.is_some() {
                    // A failed launch can already have advanced beyond the registration
                    // token. Capture its own generation before releasing lifecycle. An
                    // unconfirmed cleanup remains busy and keeps the alias reserved.
                    let failed = entry.runner.token();
                    drop(_lifecycle);
                    self.retire_workbench(alias, failed).await;
                }
                match outcome.error.clone() {
                    Some(f) => Err(f.manage_error()),
                    None => Ok((outcome, None)),
                }
            }
        }
    }

    /// Stops `alias`: its queue is failed fast (`instance_stopping`) before the runner is
    /// asked, so a person stopping an instance never waits out a waiter's timeout. The stop
    /// goes through the runner (the engine's graceful plan, then the tree down, then the port
    /// released); another alias is untouched in every way.
    pub async fn stop(&self, alias: &str) -> Result<RunnerOutcome, ManageError> {
        self.stop_inner(alias, None, false).await
    }

    /// Stops `alias` only when its runner identity and launch generation are exactly `expected`.
    /// A newer same-alias launch, or a runner removed and recreated with the same numeric
    /// generation, is left running and reported as a refusal. The queue is changed only after
    /// that atomic check accepted the stop.
    pub async fn stop_generation(&self, alias: &str, expected: RunnerToken) -> Result<RunnerOutcome, ManageError> {
        self.stop_inner(alias, Some(expected), false).await
    }

    fn refused_stop(entry: &Entry, detail: String) -> RunnerOutcome {
        let v = entry.runner.view();
        RunnerOutcome {
            alias: v.alias,
            published: false,
            spawned: false,
            port: None,
            pid: None,
            run_dir: v.run_dir,
            error: Some(crate::runner::RunnerFailure::Refused { detail }),
        }
    }

    /// Restart needs a persistent definition. Check the very entry we would stop,
    /// under its lifecycle lock, so a recreated alias cannot lose a live session.
    pub(crate) async fn stop_for_restart(&self, alias: &str) -> Result<RunnerOutcome, ManageError> {
        self.stop_inner(alias, None, true).await
    }

    async fn stop_inner(&self, alias: &str, expected: Option<RunnerToken>, restarting: bool) -> Result<RunnerOutcome, ManageError> {
        let Some(entry) = self.entry(alias).await else {
            return Err(mem_err(
                404,
                Code::InstanceUnknown,
                format!("there is no instance called {alias:?}"),
            )
            .with("alias", alias.to_string()));
        };
        // A start keeps this lock until its publish gate has answered and the registry has
        // recorded the launched engine/spec. Before then `started` is empty even though a child
        // may already exist, so answering without the lock would be a no-op stop that the start
        // simply outlived. The runner serializes the stop behind the start as well; taking the
        // same lifecycle here makes that ordering explicit instead of pretending nothing ran.
        let _lifecycle = entry.lifecycle.lock().await;
        if restarting && entry.session.is_some() {
            let detail = "this temporary route has no saved launch; reload it from the workbench";
            return Err(mem_err(409, Code::InstanceInvalid, detail).with("detail", detail));
        }
        if let Some(expected) = expected {
            if entry.runner.id() != expected.runner_id {
                return Ok(Self::refused_stop(
                    &entry,
                    format!(
                        "instance {:?} was replaced by another runner before the stop reached it; the newer runner was left alone",
                        entry.definition().alias
                    ),
                ));
            }
        }
        let outcome = match entry.started() {
            Some(started) => {
                // A crash restart may have relaunched on a fresh port: the graceful HTTP
                // stop must name the instance's *current* endpoint, never a recycled one.
                let mut spec = started.spec.clone();
                if let Some(port) = entry.runner.view().port {
                    spec.endpoint.port = port;
                }
                let queue = entry.queue.clone();
                entry
                    .runner
                    .stop_checked(&*started.engine, &spec, expected, move |generation| {
                        queue.fail_all_for(generation, QueueRefusal::Stopping);
                    })
                    .await
            }
            None => {
                // Never launched through this process (or already stopped): nothing to stop.
                if let Some(expected) = expected {
                    let now = entry.runner.token();
                    if now != expected {
                        return Ok(Self::refused_stop(
                            &entry,
                            format!(
                                "instance {:?} was replaced by another runner or launch before the stop reached it; the newer launch was left alone",
                                entry.definition().alias
                            ),
                        ));
                    }
                    entry.queue.fail_all_for(now.generation, QueueRefusal::Stopping);
                } else {
                    entry.queue.fail_all(QueueRefusal::Stopping);
                }
                let v = entry.runner.view();
                RunnerOutcome {
                    alias: v.alias.clone(),
                    published: false,
                    spawned: false,
                    port: None,
                    pid: None,
                    run_dir: v.run_dir.clone(),
                    error: None,
                }
            }
        };
        if outcome.error.is_none() {
            *entry.started.lock().unwrap_or_else(|p| p.into_inner()) = None;
            self.write_back_exit(&entry, &outcome);
            if entry.session.is_some() {
                let token = entry.runner.token();
                drop(_lifecycle);
                self.retire_workbench(alias, token).await;
            }
        }
        Ok(outcome)
    }

    /// Stops every running instance in parallel (Plinth exiting, section 2.3: each with its
    /// own wait for its tree to empty; one stuck cleanup never delays another's stop).
    pub async fn shutdown(&self) {
        let mut aliases: Vec<String> = Vec::new();
        for e in self.inner.entries.lock().await.values() {
            if e.runner.view().state == RunnerState::Running
                || e.runner.view().state == RunnerState::Starting
            {
                aliases.push(e.definition().alias);
            }
        }
        let mut futs = Vec::new();
        for alias in &aliases {
            futs.push(self.stop(alias));
        }
        let _ = futures_util::future::join_all(futs).await;
    }

    /// Picks up external definition changes (section 4.1's visibility guard), called by the
    /// gateway before a request reads the map. One `stat` of the folder's files; a file is
    /// re-read only when its stat differs, and a changed set reconciles through the store:
    ///
    /// * a new valid definition gains an entry (stopped) and its ids;
    /// * a changed definition replaces the stored one only while the instance is not busy
    ///   (a running instance keeps the definition it launched with until it stops);
    /// * a deleted file drops its entry only while not busy;
    /// * a file that cannot be parsed **keeps the previous map serving** for that alias
    ///   (section 1.5: a half-written record is never turned into a map).
    ///
    /// Returns `true` when the map was rebuilt.
    pub async fn refresh(&self) -> bool {
        let now = Self::stat_fingerprints(self.inner.store.dir());
        {
            let cached = self
                .inner
                .fingerprints
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if *cached == now {
                return false;
            }
        }
        let listed = self.inner.store.list();
        let mut entries = self.inner.entries.lock().await;
        let live_aliases: Vec<String> = listed.instances.iter().map(|i| i.alias.clone()).collect();
        for def in &listed.instances {
            let key = def.alias.to_ascii_lowercase();
            match entries.get(&key) {
                None => {
                    if let Ok(e) = Entry::new(
                        def.clone(),
                        self.inner.library.clone(),
                        self.inner.ports.clone(),
                    ) {
                        entries.insert(key, Arc::new(e));
                    }
                }
                Some(existing) => {
                    let cur = existing.definition();
                    if existing.session.is_none() && cur != *def
                        && !existing.busy()
                        && existing.queue.snapshot().queued == 0
                        && existing.queue.snapshot().in_flight == 0
                    {
                        existing.set_definition(def.clone());
                        if existing.queue.wall().is_some() {
                            existing.queue.reset();
                        }
                    }
                }
            }
        }
        let unusable: Vec<String> = listed
            .unusable
            .iter()
            .map(|u| u.alias().to_ascii_lowercase())
            .collect();
        let drop_keys: Vec<String> = entries
            .keys()
            .filter(|k| {
                !live_aliases.iter().any(|a| a.to_ascii_lowercase() == **k)
                    && entries[*k].session.is_none() && !unusable.contains(*k)
                    && !entries[*k].busy()
            })
            .cloned()
            .collect();
        for k in drop_keys {
            let Some(entry) = entries.get(&k).cloned() else {
                continue;
            };
            // The runner state can still say `stopped` while a start is hashing or building its
            // launch. Such a start holds the entry's lifecycle lock, so it is busy for this guard
            // too; deleting the file must not detach that launch from the registry.
            let lifecycle = entry.lifecycle.try_lock();
            if lifecycle.is_ok() {
                entries.remove(&k);
            }
            drop(lifecycle);
        }
        self.rebuild_map_locked(&entries).await;
        *self
            .inner
            .fingerprints
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = now;
        true
    }

    fn stat_fingerprints(dir: PathBuf) -> Fingerprints {
        let mut out = Fingerprints::new();
        let Ok(rd) = std::fs::read_dir(&dir) else {
            return out;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.to_ascii_lowercase().ends_with(".json") || name.starts_with('.') {
                continue;
            }
            if let Ok(m) = e.metadata() {
                if m.is_file() {
                    out.insert(e.path(), (m.len(), m.modified().ok()));
                }
            }
        }
        out
    }

    async fn refresh_fingerprints(&self) {
        let now = Self::stat_fingerprints(self.inner.store.dir());
        *self
            .inner
            .fingerprints
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = now;
    }

    async fn rebuild_map_locked(&self, entries: &BTreeMap<String, Arc<Entry>>) {
        let defs: Vec<Instance> = entries.values().map(|e| e.definition()).collect();
        let version = self
            .inner
            .map_version
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        let map = Arc::new(RoutingMap::build_entries(
            defs.iter()
                .map(|d| MapEntry {
                    alias: d.alias.clone(),
                    model_alias: d.model_alias.clone(),
                })
                .collect(),
            version,
        ));
        *self.inner.map.write().await = map;
    }

    /// Section 1.3's model identity for one definition, resolved off the async threads (a first
    /// hash reads the whole file). The refusals keep their own code and parameters: `model_not_found`
    /// for a model the library does not hold, `422 instance_model_mismatch` with both digests for a
    /// file whose content is not the recorded hash.
    async fn model_identity(
        &self,
        definition: &Instance,
    ) -> Result<crate::instances::ModelIdentity, ManageError> {
        let library = self.inner.library.clone();
        let model = definition.model.clone();
        tokio::task::spawn_blocking(move || {
            crate::instances::model::resolve(&library, &model, &crate::adapter::NoProgress)
        })
        .await
        .map_err(|e| {
            mem_err(
                500,
                Code::Internal,
                format!("the model of instance {:?} could not be resolved: {e}", definition.alias),
            )
        })?
    }

    /// Best-effort diagnostics write-back after a publish (section 1.2): the port and the run
    /// folder, so `last_run` names the launch a person can open. Never fails the start.
    fn write_back_diagnostics(
        &self,
        entry: &Entry,
        expected: &Instance,
        outcome: &RunnerOutcome,
    ) -> Option<Instance> {
        let mut def = expected.clone();
        if let Some(port) = outcome.port {
            def.port = Some(port);
        }
        if let Some(run_dir) = &outcome.run_dir {
            let rel = run_dir
                .strip_prefix(self.inner.library.root())
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| run_dir.to_string_lossy().replace('\\', "/"));
            def.last_run = Some(crate::instances::LastRun {
                run_dir: rel,
                pid: outcome.pid,
                started_at: Some(crate::library::utc_iso(SystemTime::now())),
                state: "running".to_string(),
            });
        }
        self.record_diagnostics(entry, expected, def)
    }

    fn record_diagnostics(
        &self,
        entry: &Entry,
        expected: &Instance,
        def: Instance,
    ) -> Option<Instance> {
        if entry.session.is_some() {
            entry.set_definition(def.clone());
            return Some(def);
        }
        let store = &self.inner.store;
        match store.update_current(expected, |disk| {
            disk.port = def.port;
            disk.last_run = def.last_run;
            disk.last_exit = def.last_exit;
        }) {
            Ok(stored) => {
                entry.set_definition(stored.clone());
                Some(stored)
            }
            Err(_) => {
                store.publications.invalidate(store, expected);
                None
            }
        }
    }

    fn write_back_exit(&self, entry: &Entry, outcome: &RunnerOutcome) {
        let expected = entry.definition();
        let Some(run) = &expected.last_run else {
            return;
        };
        if run.state != "running" {
            return;
        }
        let Some(stopped) = outcome.run_dir.as_deref() else {
            return;
        };
        let root = self.inner.library.root();
        let initial = root.join(&run.run_dir);
        let mut last = run.clone();
        if stopped != initial {
            // The watcher can relaunch in a fresh folder without publishing new
            // diagnostics. Never certify the crashed process's receipt as stopped.
            let Some(started_at) = entry.runner.stopped_restart_time(&initial, stopped) else {
                return;
            };
            let Ok(relative) = stopped.strip_prefix(root) else {
                return;
            };
            last.run_dir = relative.to_string_lossy().replace('\\', "/");
            last.pid = None;
            last.started_at = Some(started_at);
        }
        last.state = "stopped".to_string();
        if entry.session.is_some() {
            let mut stopped = expected;
            stopped.port = None;
            stopped.last_run = Some(last);
            entry.set_definition(stopped);
            self.inner.store.publications.retire(&entry.runner);
            return;
        }
        if let Ok(stored) = self.inner.store.update_current(&expected, |disk| {
            disk.port = None;
            disk.last_run = Some(last);
        }) {
            entry.set_definition(stored);
            self.inner.store.publications.retire(&entry.runner);
        }
    }

    /// A failed start's diagnostics (sections 1.2 and 2.5), written the way a crash leaves its own:
    /// `last_exit` keeps `state` `failed`, the exit code when the engine's exit produced one, and
    /// `line` — the engine's own last error line the runner selected (`last_engine_error_line`,
    /// capped at 4 KiB), never a sentence Plinth worded — so `plinth instance show`/`list` can say
    /// why the start failed even after the run folder is gone. `last_run` names this attempt's
    /// folder, which is where the whole log still is. Best effort: a failed start's outcome never
    /// depends on this write, and a start that never reached a run folder writes nothing.
    fn write_back_failure(&self, entry: &Entry, expected: &Instance, outcome: &RunnerOutcome) {
        if outcome.error.is_none() {
            return;
        }
        let Some(run_dir) = &outcome.run_dir else {
            return;
        };
        let view = entry.runner.view();
        let mut def = expected.clone();
        def.port = None;
        let rel = run_dir
            .strip_prefix(self.inner.library.root())
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| run_dir.to_string_lossy().replace('\\', "/"));
        def.last_run = Some(crate::instances::LastRun {
            run_dir: rel,
            pid: outcome.pid,
            started_at: Some(crate::library::utc_iso(SystemTime::now())),
            state: "failed".to_string(),
        });
        def.last_exit = Some(crate::instances::LastExit {
            at: crate::library::utc_iso(SystemTime::now()),
            state: "failed".to_string(),
            exit_code: view.last_exit_code,
            line: view
                .last_exit_line
                .as_deref()
                .map(crate::runner::capped_exit_line),
        });
        self.record_diagnostics(entry, expected, def);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(alias: &str, model_alias: Option<&str>) -> Instance {
        Instance::new(
            alias,
            model_alias.map(str::to_string),
            crate::instances::EngineRef::no_build_selected(crate::types::EngineId::LlamaCpp),
            crate::instances::ModelRef {
                sha256: None,
                library_id: "owner/repo/rev/model.gguf".into(),
                name: "model.gguf".into(),
                size_bytes: 4,
                shards: 1,
            },
            crate::instances::LaunchParams::default(),
        )
    }

    fn map_of(defs: &[Instance]) -> RoutingMap {
        RoutingMap::build(defs)
    }

    #[test]
    fn routing_precedence_follows_section_4_1() {
        let two = map_of(&[
            def("default", Some("Qwen3-0.6B-Q8_0")),
            def("coder", Some("coder-1.7B")),
        ]);
        // Row 2: by either id, case-insensitive, trimmed.
        assert_eq!(
            two.route_model(Some("coder-1.7b")),
            RouteOutcome::Instance {
                alias: "coder".into(),
                kind: RouteKind::Id
            }
        );
        assert_eq!(
            two.route_model(Some("  default ")),
            RouteOutcome::Instance {
                alias: "default".into(),
                kind: RouteKind::Id
            }
        );
        // Row 3: empty → default.
        for empty in [None, Some(""), Some("   ")] {
            assert_eq!(
                two.route_model(empty),
                RouteOutcome::Instance {
                    alias: "default".into(),
                    kind: RouteKind::Default
                },
                "{empty:?}"
            );
        }
        // Row 5: explicit unknown with two instances → 404 with every known id; never default.
        match two.route_model(Some("gpt-4o")) {
            RouteOutcome::NotFound { id, known } => {
                assert_eq!(id, "gpt-4o");
                assert_eq!(
                    known,
                    vec!["coder", "coder-1.7B", "default", "Qwen3-0.6B-Q8_0"]
                );
            }
            other => panic!("{other:?}"),
        }

        // Row 4: the same unknown name with exactly one instance → compat, logged as such.
        let one = map_of(&[def("coder", Some("coder-1.7B"))]);
        assert_eq!(
            one.route_model(Some("gpt-4o")),
            RouteOutcome::Instance {
                alias: "coder".into(),
                kind: RouteKind::Compat
            }
        );
        // Row 3 second half: empty with no `default` but one instance → that one.
        assert_eq!(
            one.route_model(Some("")),
            RouteOutcome::Instance {
                alias: "coder".into(),
                kind: RouteKind::Default
            }
        );

        // Row 6: empty, two instances, no default → 404 with the list.
        let nodef = map_of(&[def("alpha", None), def("beta", None)]);
        assert!(matches!(
            nodef.route_model(None),
            RouteOutcome::NotFound { .. }
        ));

        // Row 7: no instance at all.
        let empty = map_of(&[]);
        assert_eq!(
            empty.route_model(Some("anything")),
            RouteOutcome::NoInstances
        );
        assert_eq!(empty.route_model(None), RouteOutcome::NoInstances);
        assert!(empty.known_ids().is_empty());
    }

    #[test]
    fn a_duplicated_id_is_refused_not_resolved() {
        // Two hand-edited records claiming one model_alias (the store refuses this at create;
        // the map still must not pick a winner when files arrive another way, section 4.1).
        let m = map_of(&[
            def("alpha", Some("shared")),
            def("beta", Some("shared")),
            def("gamma", Some("solo")),
        ]);
        assert_eq!(
            m.resolve("SHARED"),
            IdResolution::Conflict {
                id: "SHARED".into(),
                aliases: vec!["alpha".into(), "beta".into()],
            }
        );
        // The duplicated id is not listed; every other id keeps routing.
        assert!(
            !m.known_ids().contains(&"shared".to_string()),
            "{:?}",
            m.known_ids()
        );
        assert_eq!(m.resolve("solo"), IdResolution::Found("gamma".into()));
        assert_eq!(
            m.route_model(Some("shared")),
            RouteOutcome::Conflict {
                id: "shared".into(),
                aliases: vec!["alpha".into(), "beta".into()]
            }
        );
        // An alias meeting another's model_alias is the same refusal.
        let m2 = map_of(&[def("alpha", Some("beta")), def("beta", None)]);
        assert!(
            matches!(m2.resolve("beta"), IdResolution::Conflict { .. }),
            "{:?}",
            m2.resolve("beta")
        );
    }

    /// The gateway holds a queue handle and a permit **across awaits** in one request future, so
    /// both have to be `Send` (a `std::sync::MutexGuard` on some other thread is not enough).
    #[test]
    fn the_queue_and_its_permit_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<InstanceQueue>();
        assert_send::<QueuePermit>();
        assert_send::<InstanceRegistry>();
    }

    #[tokio::test]
    async fn queue_grants_fifo_times_out_and_fails_fast() {
        let q = InstanceQueue::new(QueueParams {
            waiters: 4,
            wait_secs: 30,
        });
        let _held = q.acquire().await.expect("the slot");
        // Four waiters queue behind it; the fifth is refused at once.
        let mut handles = Vec::new();
        for _ in 0..4 {
            let qc = q.clone();
            handles.push(tokio::spawn(async move { qc.acquire().await.map(|_| ()) }));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(q.snapshot().queued, 4);
        assert_eq!(q.acquire().await.err(), Some(QueueRefusal::Busy));

        // Dropping a waiter (the client disconnected) returns its place: the queue shrinks
        // and a fresh waiter is admissible again.
        handles.pop().expect("a waiter").abort();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(q.snapshot().queued, 3, "the aborted waiter freed its place");
        assert!(q.snapshot().cancelled_total >= 1, "{:?}", q.snapshot());

        // Release grants in FIFO order; each release hands the slot on.
        drop(_held);
        for h in handles {
            let _ = tokio::time::timeout(Duration::from_secs(5), h)
                .await
                .expect("a waiter finishes")
                .expect("task")
                .expect("granted");
            // Re-acquire/release cycle is exercised by the next waiter in line.
        }
        assert_eq!(q.snapshot().in_flight, 0);

        // Timeout: a waiter returns its place after wait_secs (never the slot).
        let fast = InstanceQueue::new(QueueParams {
            waiters: 4,
            wait_secs: 1,
        });
        let held2 = fast.acquire().await.expect("the slot");
        let t0 = Instant::now();
        let refused = tokio::time::timeout(Duration::from_secs(5), fast.acquire())
            .await
            .expect("the wait ends");
        assert_eq!(refused.err(), Some(QueueRefusal::WaitTimeout));
        assert!(
            t0.elapsed() >= Duration::from_millis(900),
            "waited {:?}",
            t0.elapsed()
        );
        assert_eq!(
            fast.snapshot().queued,
            0,
            "the timed-out waiter left the queue"
        );
        drop(held2);

        // fail_all answers every waiter at once with the state-change refusal.
        let q3 = InstanceQueue::new(QueueParams::default());
        let held3 = q3.acquire().await.expect("the slot");
        let qc = q3.clone();
        let waiter = tokio::spawn(async move { qc.acquire().await.map(|_| ()) });
        tokio::time::sleep(Duration::from_millis(100)).await;
        q3.fail_all(QueueRefusal::Stopping);
        let got = tokio::time::timeout(Duration::from_secs(5), waiter)
            .await
            .expect("the waiter is answered at once");
        assert_eq!(got.expect("task").err(), Some(QueueRefusal::Stopping));
        // New arrivals fail fast behind the wall; the holder is untouched (runs to completion).
        assert_eq!(q3.acquire().await.err(), Some(QueueRefusal::Stopping));
        assert_eq!(q3.snapshot().in_flight, 1, "the holder was never revoked");
        drop(held3);
        q3.reset();
        let _p = q3.acquire().await.expect("admitted again after reset");
    }

    /// Late lifecycle events of an older launch are generation-scoped: they must not wall, reset
    /// or clear the queue of the newer launch, while events of the current generation still do.
    #[tokio::test]
    async fn older_generation_queue_events_never_wall_or_reset_a_newer_launch() {
        let q = InstanceQueue::new(QueueParams::default());
        q.reset_for(2);
        assert!(!q.fail_all_for(1, QueueRefusal::Stopping), "an old Stopped event is ignored");
        assert!(q.wall().is_none());
        let permit = q.acquire().await.expect("the newer launch queue stays open");
        drop(permit);
        q.fail_all_for(2, QueueRefusal::Failed("new failure".into()));
        assert_eq!(q.wall(), Some(QueueRefusal::Failed("new failure".into())));
        q.reset_for(1);
        assert!(q.wall().is_some(), "an old reset event must not lift the newer launch's wall");
        assert_eq!(q.acquire().await.err(), Some(QueueRefusal::Failed("new failure".into())));
        q.reset_for(2);
        assert!(q.wall().is_none());
        assert!(q.acquire().await.is_ok());
    }

    /// A late `Running` event of the same launch generation must not lift the wall a stop put
    /// up: a stuck cleanup is still stopping, and the next launch generation is what reopens it.
    #[tokio::test]
    async fn late_same_generation_running_event_does_not_lift_stopping_wall() {
        let q = InstanceQueue::new(QueueParams::default());
        q.reset_for(1);
        assert!(q.fail_all_for(1, QueueRefusal::Stopping));
        q.reset_for(1);
        assert_eq!(q.wall(), Some(QueueRefusal::Stopping));
        assert_eq!(q.acquire().await.err(), Some(QueueRefusal::Stopping));
        q.reset_for(2);
        assert!(q.wall().is_none(), "a newer launch generation may reopen the queue");
        assert!(q.acquire().await.is_ok());
    }
}
