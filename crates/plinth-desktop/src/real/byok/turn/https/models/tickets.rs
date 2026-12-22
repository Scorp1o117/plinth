//! Private host boundary. The host creates one Window per actual WebView lifetime
//! and retains it until destruction. Never deserialize window identity or consent.
use super::super::super::window::{Main, Window};
use super::super::super::STORE;
use super::{checked, Listing, Result, Session, Value, CANCELLED, STALE};
use std::sync::{Arc, Mutex};
use std::time::Instant;

struct Slot {
    id: String,
    pending: Option<Listing>,
}

#[derive(Default)]
struct State {
    closed: bool,
    slot: Option<Slot>,
}

// Owns clones of the exact lifecycle Window (shared destroyed flag) and Session
// (shared generation channel), so a ticket holder never borrows the lifecycle
// slot or its own fields. The presenter type stays generic so the host can keep
// a 'static callback while tests may borrow one for the duration of the test.
struct Tickets<P> {
    owner: Window,
    session: Arc<Session>,
    present: P,
    state: Mutex<State>,
}

impl<P> Tickets<P>
where
    P: Fn(usize, &[u16], &dyn Fn() -> bool) -> Option<Vec<u16>> + Sync,
{
    // The lifecycle supplies both pieces together. A new window never shares
    // the previous window's cancellation channel.
    fn for_main(main: &Arc<Main>, present: P) -> Self {
        Self::new(&main.owner, &main.session, present)
    }

    fn new(owner: &Window, session: &Arc<Session>, present: P) -> Self {
        Self {
            owner: owner.clone(),
            session: session.clone(),
            present,
            state: Mutex::default(),
        }
    }

    fn authorize(&self, caller: &Window) -> Result<std::sync::MutexGuard<'_, State>> {
        // A recycled HWND or a second window with the same label is insufficient.
        if !self.owner.same(caller) {
            return Err(STALE);
        }
        let state = self.state.lock().map_err(|_| STORE)?;
        if state.closed || self.owner.destroyed() {
            return Err(STALE);
        }
        Ok(state)
    }

    fn prepare(&self, caller: &Window, key_ref: &str) -> Result<String> {
        let id = plinth_runtime::settings::generate_access_key().map_err(|_| STORE)?;
        self.stage(caller, key_ref, id)
    }

    fn stage(&self, caller: &Window, key_ref: &str, id: String) -> Result<String> {
        let mut state = self.authorize(caller)?;
        state.slot = None;
        let listing = self.session.prepare_models(key_ref)?;
        if caller.destroyed() {
            return Err(STALE);
        }
        state.slot = Some(Slot {
            id: id.clone(),
            pending: Some(listing),
        });
        Ok(id)
    }

    fn cancel(&self, caller: &Window, id: &str) -> Result<()> {
        let mut state = self.authorize(caller)?;
        if !state.slot.as_ref().is_some_and(|slot| slot.id == id) {
            return Err(STALE);
        }
        self.session.invalidate()?;
        state.slot = None;
        Ok(())
    }

    // Delayed host cleanup is optional for correctness. Never cancel a newer
    // question or a request that has already consumed its ticket.
    fn expire(&self, id: &str) -> Result<()> {
        let mut state = self.state.lock().map_err(|_| STORE)?;
        if state.slot.as_ref().is_some_and(|slot| {
            slot.id == id && slot.pending.as_ref().is_some_and(|p| Instant::now() >= p.expires)
        }) {
            state.slot = None;
        }
        Ok(())
    }

    fn close(&self, caller: &Window) -> Result<()> {
        let mut state = self.authorize(caller)?;
        state.closed = true;
        state.slot = None;
        self.session.invalidate()?;
        Ok(())
    }

    fn review(&self, caller: &Window, id: &str) -> Result<Value> {
        self.consume(caller, id, |listing, confirm| listing.list_models(confirm))
    }

    fn consume(
        &self,
        caller: &Window,
        id: &str,
        execute: impl FnOnce(Listing, &dyn Fn(&str) -> bool) -> Result<Value>,
    ) -> Result<Value> {
        // Take before invoking any host code. Keep only the ID for cancellation.
        let listing = self
            .authorize(caller)?
            .slot
            .as_mut()
            .filter(|slot| slot.id == id)
            .and_then(|slot| slot.pending.take())
            .ok_or(STALE)?;
        let result = (|| {
            let deadline = listing.expires;
            let generation = listing.generation;
            let live = || {
                !caller.destroyed()
                    && Instant::now() < deadline
                    && *self.session.generation.borrow() == generation
            };
            if !live() {
                return Err(STALE);
            }
            self.session
                .locked(|store| checked(store, &listing.target, "").map(|_| ()))?;
            let endpoint = listing.endpoint.as_str().to_owned();
            let document: Vec<u16> = format!(
                "GET {endpoint}\r\n仅使用已保存的凭据获取一次模型列表，不发送聊天内容。\r\nUse saved credentials once to list models. No chat content will be sent."
            ).encode_utf16().collect();
            execute(listing, &|url| {
                url == endpoint
                    && live()
                    && (self.present)(caller.hwnd.get(), &document, &live)
                        .is_some_and(|receipt| receipt == document)
                    && live()
            })
        })();
        // A reentrant prepare/cancel must never publish an old result or clear
        // the newer slot. Expiry limits first dispatch, not an in-flight GET.
        let mut state = self.authorize(caller)?;
        if !state.slot.as_ref().is_some_and(|slot| slot.id == id) {
            return Err(CANCELLED);
        }
        state.slot = None;
        result
    }
}

// Minimal host-owned holder: it owns the lifecycle Main (exact Window/Session
// revocation channel) and the ticket state together, with no self-reference.
// Moving this value between synchronous host scopes keeps the prepared ticket
// addressable; Main::destroy on the old Arc revokes it and never the replacement.
// Send + Sync lets the host keep it in managed state or a blocking worker, but
// it does not authenticate an IPC caller: the host must still map the actual
// caller WebView to this holder before calling any method.
pub(crate) struct HostTickets<P> {
    main: Arc<Main>,
    tickets: Tickets<P>,
}

impl<P> HostTickets<P>
where
    P: Fn(usize, &[u16], &dyn Fn() -> bool) -> Option<Vec<u16>> + Send + Sync,
{
    pub(crate) fn new(main: Arc<Main>, present: P) -> Self {
        let tickets = Tickets::for_main(&main, present);
        Self { main, tickets }
    }

    pub(crate) fn stage(&self, key_ref: &str, id: String) -> std::result::Result<String, &'static str> {
        self.tickets.stage(&self.main.owner, key_ref, id)
    }

    pub(crate) fn prepare(&self, key_ref: &str) -> std::result::Result<String, &'static str> {
        self.tickets.prepare(&self.main.owner, key_ref)
    }

    pub(crate) fn review(&self, id: &str) -> std::result::Result<Value, &'static str> {
        self.tickets.review(&self.main.owner, id)
    }

    pub(crate) fn cancel(&self, id: &str) -> std::result::Result<(), &'static str> {
        self.tickets.cancel(&self.main.owner, id)
    }

    pub(crate) fn expire(&self, id: &str) -> std::result::Result<(), &'static str> {
        self.tickets.expire(id)
    }

    pub(crate) fn close(&self) -> std::result::Result<(), &'static str> {
        self.tickets.close(&self.main.owner)
    }

    pub(crate) fn destroy(&self) {
        self.main.destroy();
    }

    #[cfg(test)]
    fn consume_with(
        &self,
        id: &str,
        execute: impl FnOnce(Listing, &dyn Fn(&str) -> bool) -> Result<Value>,
    ) -> Result<Value> {
        self.tickets.consume(&self.main.owner, id, execute)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) mod wire_tls;
