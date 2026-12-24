//! Host-only single turn. The transport may start
//! exactly one POST and must return before waiting for the response.
use super::super::{chat::CHAT_COMPLETIONS, diag};
use super::{check_raw_url, read_binding, Binding, Profile, Result, SecretStore, STALE, STORE};
use serde_json::{json, Value};
use std::sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

pub(crate) type Live = Arc<dyn Fn() -> bool + Send + Sync>;

const CANCELLED: &str = "byok_cancelled";
const FAILED: &str = "byok_request_failed";

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum FinishReason {
    Length,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TurnReply {
    pub(crate) answer: String,
    pub(crate) finish_reason: Option<FinishReason>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TurnReplyWire {
    pub(crate) answer: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) finish_reason: Option<FinishReason>,
}

impl TurnReply {
    pub(crate) fn wire(&self) -> TurnReplyWire {
        TurnReplyWire {
            answer: self.answer.clone(),
            finish_reason: self.finish_reason,
        }
    }
}

mod window;
pub(crate) use window::Main;
pub(crate) use window::Window;
#[cfg(not(test))]
pub(crate) use window::{listing_lifecycle, turn_lifecycle};

struct Session {
    generation: watch::Sender<u64>,
    #[cfg(test)]
    gate: super::gate::Gate,
    #[cfg(test)]
    store: plinth_runtime::secrets::MemorySecrets,
}

// No Clone, Debug, Deserialize or IPC representation. Confirmation consumes the
// host's own immutable snapshot, never a second copy supplied by the caller.
struct Turn<'a> {
    session: &'a Session,
    generation: u64,
    expires: Instant,
    target: Profile,
    endpoint: String,
    text: String,
    handed: Arc<AtomicBool>,
}

// Only called under the same credential gate as save and delete.
fn checked(store: &dyn SecretStore, selected: &Profile, text: &str) -> Result<Binding> {
    let binding = read_binding(store)?.ok_or(STALE)?;
    let active = &binding.profile;
    if active.key_ref != selected.key_ref || active.base_url != selected.base_url || active.model != selected.model {
        return Err(STALE);
    }
    check_raw_url(&active.base_url)?;
    if text.contains(&binding.api_key) {
        return Err(super::INVALID);
    }
    Ok(binding)
}

impl Session {
    #[cfg(not(test))]
    fn new() -> Self {
        Self { generation: watch::channel(0).0 }
    }

    fn locked<T>(&self, op: impl FnOnce(&dyn SecretStore) -> Result<T>) -> Result<T> {
        #[cfg(not(test))]
        {
            super::with_store(op)
        }
        #[cfg(test)]
        {
            self.gate.run(|| op(&self.store))
        }
    }

    // Starting a new preview, switching away and cancelling all retire old results.
    fn invalidate(&self) -> Result<u64> {
        let mut next = None;
        self.generation.send_modify(|generation| {
            next = generation.checked_add(1);
            if let Some(value) = next {
                *generation = value;
            }
        });
        next.ok_or(STORE)
    }

    fn prepare(&self, selected: &Profile, text: String) -> Result<Turn<'_>> {
        let generation = self.invalidate()?;
        self.prepare_with_generation(generation, selected, text)
    }

    // Split from invalidation so a host stage can revoke an earlier confirmation
    // before its fallible profile read without advancing the generation twice.
    fn prepare_with_generation(&self, generation: u64, selected: &Profile, text: String) -> Result<Turn<'_>> {
        if text.trim().is_empty() {
            return Err(super::INVALID);
        }
        let target = self.locked(|store| Ok(checked(store, selected, &text)?.profile))?;
        // Same bare-origin default and single trailing slash rule as describeService.
        let url = reqwest::Url::parse(&target.base_url).map_err(|_| super::INVALID)?;
        let base = url.as_str().strip_suffix('/').unwrap_or(url.as_str());
        let endpoint = if url.path() == "/" {
            format!("{base}{CHAT_COMPLETIONS}")
        } else {
            format!("{base}{}", CHAT_COMPLETIONS.strip_prefix("/v1").ok_or(FAILED)?)
        };
        Ok(Turn {
            session: self,
            generation,
            expires: Instant::now() + Duration::from_secs(60),
            target,
            endpoint,
            text,
            handed: Arc::default(),
        })
    }
}

impl Turn<'_> {
    fn current(&self) -> Result<watch::Ref<'_, u64>> {
        let generation = self.session.generation.borrow();
        if *generation != self.generation {
            return Err(CANCELLED);
        }
        Ok(generation)
    }

    fn send_verified<Wait>(
        self,
        confirm: impl FnOnce(&confirmation::Document) -> Option<Vec<u16>>,
        post_once: impl FnOnce(&str, &str, &[u8]) -> Result<Wait>,
    ) -> Result<String>
    where
        Wait: FnOnce() -> Result<(u16, Vec<u8>)>,
    {
        self.send_verified_reply(confirm, post_once).map(|reply| reply.answer)
    }

    fn send_verified_reply<Wait>(
        self,
        confirm: impl FnOnce(&confirmation::Document) -> Option<Vec<u16>>,
        post_once: impl FnOnce(&str, &str, &[u8]) -> Result<Wait>,
    ) -> Result<TurnReply>
    where
        Wait: FnOnce() -> Result<(u16, Vec<u8>)>,
    {
        drop(self.current()?);
        if Instant::now() >= self.expires {
            return Err(STALE);
        }
        let doc = confirmation::Document::new(&self.endpoint, &self.target.model, &self.text)
            .ok_or(super::INVALID)?;
        if !confirm(&doc).is_some_and(|data| doc.matches(&data)) {
            return Err(CANCELLED);
        }
        let body = serde_json::to_vec(&json!({
            "model": self.target.model, "stream": false,
            "messages": [{"role": "user", "content": self.text}]
        }))
        .map_err(|_| FAILED)?;

        let wait = self.session.locked(|store| {
            let binding = checked(store, &self.target, &self.text)?;
            // Serialize cancellation against the handoff. Do not hold either lock
            // across response latency. No retry, redirect or fallback.
            let _active = self.current()?;
            if Instant::now() >= self.expires {
                return Err(STALE);
            }
            let wait = post_once(&self.endpoint, &binding.api_key, &body).map_err(|_| FAILED)?;
            self.handed.store(true, Ordering::Release);
            Ok(wait)
        })?;

        // Check registered secrets without filtering ordinary user-facing content.
        // Recheck both generation and binding before publishing even an error.
        let response = wait();
        drop(self.current()?);
        let response = response.and_then(|(status, bytes)| {
            if status != 200 {
                return Err(FAILED);
            }
            let reply: Value = serde_json::from_slice(&bytes).map_err(|_| FAILED)?;
            let choice = &reply["choices"][0];
            let message = &choice["message"];
            let answer = message["content"].as_str().ok_or(FAILED)?;
            if message["role"] != "assistant" || diag::contains_known_secret(answer) {
                return Err(FAILED);
            }
            if answer.trim().is_empty() {
                return Err(FAILED);
            }
            let finish_reason = match choice["finish_reason"].as_str() {
                Some("length") => Some(FinishReason::Length),
                _ => None,
            };
            Ok(TurnReply {
                answer: answer.to_owned(),
                finish_reason,
            })
        });
        self.session.locked(|store| {
            let _active = self.current()?;
            let latest = checked(store, &self.target, &self.text)?;
            let reply = response.map_err(|_| FAILED)?;
            // Short credentials are deliberately absent from the diagnostics registry.
            if reply.answer.contains(&latest.api_key) {
                return Err(FAILED);
            }
            Ok(reply)
        })
    }
}

mod https;
mod confirmation;
mod native;
mod presenter;
mod host;
pub(crate) use host::TurnHost;
#[cfg(not(test))]
pub(crate) use host::{NativePresenter, TurnInstance};

// One main WebView. A ticket can open the native question once. It is never
// proof of consent. Keep cancellation addressable while the worker is waiting.
struct Slot<'a> {
    id: String,
    pending: Option<Turn<'a>>,
    handed: Arc<AtomicBool>,
}

pub struct Bridge<'a> {
    session: &'a Session,
    slot: Mutex<Option<Slot<'a>>>,
}

#[cfg(not(test))]
pub fn bridge() -> &'static Bridge<'static> {
    use std::sync::OnceLock;
    static SESSION: OnceLock<Session> = OnceLock::new();
    static BRIDGE: OnceLock<Bridge<'static>> = OnceLock::new();
    BRIDGE.get_or_init(|| Bridge {
        session: SESSION.get_or_init(Session::new),
        slot: Mutex::default(),
    })
}

impl<'a> Bridge<'a> {
    pub fn prepare(&self, req: super::Draft) -> Result<String> {
        let id = plinth_runtime::settings::generate_access_key().map_err(|_| STORE)?;
        self.stage(req, id)
    }

    fn stage(&self, req: super::Draft, id: String) -> Result<String> {
        if req.text.contains('\0') || diag::contains_known_secret(&req.text) {
            return Err(super::INVALID);
        }
        let profile = self.session.locked(|store| super::preview_profile(store, &req.key_ref))?;
        let mut slot = self.slot.lock().map_err(|_| STORE)?;
        let turn = self.session.prepare(&profile, req.text)?;
        https::destination(&turn.endpoint)?;
        *slot = Some(Slot { id: id.clone(), handed: turn.handed.clone(), pending: Some(turn) });
        Ok(id)
    }

    // If the renderer disappeared between the two commands, release the
    // abandoned text too. Never expire a later ticket or an in-flight request.
    pub fn expire(&self, id: &str) {
        if let Ok(mut slot) = self.slot.lock() {
            if slot.as_ref().is_some_and(|s| s.id == id && s.pending.is_some()) {
                *slot = None;
            }
        }
    }

    fn take(&self, id: &str) -> Result<Turn<'a>> {
        self.slot.lock().map_err(|_| STORE)?.as_mut()
            .filter(|s| s.id == id).and_then(|s| s.pending.take()).ok_or(STALE)
    }

    #[cfg(not(test))]
    pub fn review(&self, id: &str, owner: usize) -> Result<String> {
        let turn = self.take(id)?;
        let handed = turn.handed.clone();
        let deadline = turn.expires;
        let generation = turn.generation;
        let live = self.session.generation.subscribe();
        let result = turn.send_https(|doc| {
            native::show(owner, doc, move || Instant::now() < deadline && *live.borrow() == generation)
        });
        let result = match result {
            Err(_) if handed.load(Ordering::Acquire) => Err("byok_after_handoff"),
            other => other,
        };
        let mut slot = self.slot.lock().map_err(|_| STORE)?;
        if slot.as_ref().is_some_and(|s| s.id == id) {
            *slot = None;
        }
        result
    }

    // Unknown/completed is conservatively reported as possibly handed off.
    pub fn cancel(&self, id: &str) -> Result<bool> {
        let mut slot = self.slot.lock().map_err(|_| STORE)?;
        if !slot.as_ref().is_some_and(|s| s.id == id) {
            return Ok(true);
        }
        self.session.invalidate()?;
        Ok(slot.take().ok_or(STALE)?.handed.load(Ordering::Acquire))
    }
}

// Lifecycle-bound single-turn ticket holder. The host lifecycle supplies one
// Main (distinct Window owner + cancellation Session) per actual WebView;
// a caller must present that exact owner token, never a label or HWND.
struct PendingTurn {
    generation: u64,
    expires: Instant,
    target: Profile,
    endpoint: String,
    text: String,
}

struct TurnSlot {
    id: String,
    handed: Arc<AtomicBool>,
    pending: Option<PendingTurn>,
}

#[derive(Default)]
struct TurnState {
    closed: bool,
    slot: Option<TurnSlot>,
}

pub(crate) struct HostTurns<P> {
    main: Arc<Main>,
    state: Mutex<TurnState>,
    present: P,
}

impl HostTurns<fn(usize, &[u16], Live) -> Option<Vec<u16>>> {
    // Host-side constructor for the existing native dialog. It still requires
    // a host-owned Window token; no IPC command is wired to this yet.
    #[allow(dead_code)]
    pub(crate) fn new_native(main: Arc<Main>) -> Self {
        Self::new(main, presenter::native)
    }
}

impl<P> HostTurns<P>
where
    P: Fn(usize, &[u16], Live) -> Option<Vec<u16>> + Send + Sync,
{
    pub(crate) fn new(main: Arc<Main>, present: P) -> Self {
        Self { main, state: Mutex::default(), present }
    }

    fn authorize(&self, caller: &Window) -> Result<std::sync::MutexGuard<'_, TurnState>> {
        // A label, recycled HWND or current/focused window is not caller identity.
        if !self.main.owner.same(caller) || caller.destroyed() {
            return Err(STALE);
        }
        let state = self.state.lock().map_err(|_| STORE)?;
        if state.closed || self.main.owner.destroyed() {
            return Err(STALE);
        }
        Ok(state)
    }

    pub(crate) fn prepare(&self, caller: &Window, req: super::Draft) -> Result<String> {
        let id = plinth_runtime::settings::generate_access_key().map_err(|_| STORE)?;
        self.stage(caller, req, id)
    }

    pub(crate) fn stage(&self, caller: &Window, req: super::Draft, id: String) -> Result<String> {
        let mut state = self.authorize(caller)?;
        // An authorized replacement revokes any earlier confirmation before text validation or
        // the fallible profile read. Unauthorized callers return before touching the old slot.
        let generation = self.main.session.invalidate()?;
        state.slot = None;
        if req.text.contains('\0') || diag::contains_known_secret(&req.text) {
            return Err(super::INVALID);
        }
        let profile = self.main.session.locked(|store| super::preview_profile(store, &req.key_ref))?;
        let turn = self.main.session.prepare_with_generation(generation, &profile, req.text)?;
        https::destination(&turn.endpoint)?;
        let Turn { generation, expires, target, endpoint, text, handed, .. } = turn;
        if state.closed || self.main.owner.destroyed() {
            return Err(STALE);
        }
        state.slot = Some(TurnSlot {
            id: id.clone(),
            handed,
            pending: Some(PendingTurn { generation, expires, target, endpoint, text }),
        });
        Ok(id)
    }

    fn take(&self, caller: &Window, id: &str) -> Result<(PendingTurn, Arc<AtomicBool>)> {
        let mut state = self.authorize(caller)?;
        let slot = state.slot.as_mut().filter(|s| s.id == id).ok_or(STALE)?;
        let pending = slot.pending.take().ok_or(STALE)?;
        Ok((pending, slot.handed.clone()))
    }

    fn finish<T>(&self, id: &str, handed: Arc<AtomicBool>, result: Result<T>) -> Result<T> {
        let mut state = self.state.lock().map_err(|_| STORE)?;
        let still_current = state.slot.as_ref().is_some_and(|s| s.id == id);
        let closed = state.closed || self.main.owner.destroyed();
        if still_current {
            state.slot = None;
        }
        drop(state);
        match result {
            Ok(_) if closed || !still_current => {
                Err(if handed.load(Ordering::Acquire) { "byok_after_handoff" } else { CANCELLED })
            }
            Err(_) if handed.load(Ordering::Acquire) => Err("byok_after_handoff"),
            other => other,
        }
    }

    pub(crate) fn review(&self, caller: &Window, id: &str) -> Result<String> {
        self.review_reply(caller, id).map(|reply| reply.answer)
    }

    pub(crate) fn review_reply(&self, caller: &Window, id: &str) -> Result<TurnReply> {
        let (pending, handed) = self.take(caller, id)?;
        let live_owner = self.main.owner.clone();
        let deadline = pending.expires;
        let generation = pending.generation;
        let live = self.main.session.generation.subscribe();
        let hwnd = caller.hwnd.get();
        let alive: Live = Arc::new(move || {
            !live_owner.destroyed() && Instant::now() < deadline && *live.borrow() == generation
        });
        let turn = Turn {
            session: self.main.session.as_ref(),
            generation,
            expires: deadline,
            target: pending.target,
            endpoint: pending.endpoint,
            text: pending.text,
            handed: handed.clone(),
        };
        let result = turn.send_https_reply(|doc| (self.present)(hwnd, &doc.units, alive));
        self.finish(id, handed, result)
    }

    #[cfg(test)]
    fn review_with<Wait>(
        &self,
        caller: &Window,
        id: &str,
        post_once: impl FnOnce(&str, &str, &[u8]) -> Result<Wait>,
    ) -> Result<String>
    where
        Wait: FnOnce() -> Result<(u16, Vec<u8>)>,
    {
        let (pending, handed) = self.take(caller, id)?;
        let live_owner = self.main.owner.clone();
        let deadline = pending.expires;
        let generation = pending.generation;
        let live = self.main.session.generation.subscribe();
        let hwnd = caller.hwnd.get();
        let alive: Live = Arc::new(move || {
            !live_owner.destroyed() && Instant::now() < deadline && *live.borrow() == generation
        });
        let turn = Turn {
            session: self.main.session.as_ref(),
            generation,
            expires: deadline,
            target: pending.target,
            endpoint: pending.endpoint,
            text: pending.text,
            handed: handed.clone(),
        };
        let result = turn.send_verified(|doc| (self.present)(hwnd, &doc.units, alive), post_once);
        self.finish(id, handed, result)
    }

    pub(crate) fn cancel(&self, caller: &Window, id: &str) -> Result<bool> {
        let mut state = self.authorize(caller)?;
        if !state.slot.as_ref().is_some_and(|s| s.id == id) {
            return Err(STALE);
        }
        self.main.session.invalidate()?;
        let slot = state.slot.take().ok_or(STALE)?;
        Ok(slot.handed.load(Ordering::Acquire))
    }

    pub(crate) fn close(&self, caller: &Window) -> Result<()> {
        let mut state = self.authorize(caller)?;
        state.closed = true;
        state.slot = None;
        self.main.session.invalidate()?;
        Ok(())
    }

    pub(crate) fn expire(&self, id: &str) -> Result<()> {
        let mut state = self.state.lock().map_err(|_| STORE)?;
        if state.slot.as_ref().is_some_and(|s| {
            s.id == id && s.pending.as_ref().is_some_and(|p| Instant::now() >= p.expires)
        }) {
            state.slot = None;
        }
        Ok(())
    }

    pub(crate) fn destroy(&self) {
        self.main.destroy();
        if let Ok(mut state) = self.state.lock() {
            state.closed = true;
            state.slot = None;
        }
    }
}

#[cfg(test)]
mod tests;
