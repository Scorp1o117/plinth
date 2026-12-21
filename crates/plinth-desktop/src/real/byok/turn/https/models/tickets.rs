//! Private host boundary. The host creates one Window per actual WebView lifetime
//! and retains it until destruction. Never deserialize window identity or consent.
use super::super::super::window::{Main, Window};
use super::super::super::STORE;
use super::{checked, Listing, Result, Session, Value, CANCELLED, STALE};
use std::sync::Mutex;
use std::time::Instant;

// Only a trusted native presenter may issue this receipt after an explicit
// click and a complete control readback. No presenter or IPC is installed yet.
type Presenter<'a> = dyn Fn(usize, &[u16], &dyn Fn() -> bool) -> Option<Vec<u16>> + Sync + 'a;

struct Slot<'a> {
    id: String,
    pending: Option<Listing<'a>>,
}

#[derive(Default)]
struct State<'a> {
    closed: bool,
    slot: Option<Slot<'a>>,
}

struct Tickets<'a> {
    owner: &'a Window,
    session: &'a Session,
    present: &'a Presenter<'a>,
    state: Mutex<State<'a>>,
}

impl<'a> Tickets<'a> {
    // The lifecycle supplies both pieces together. A new window never shares
    // the previous window's cancellation channel.
    fn for_main<S: std::borrow::Borrow<Session>>(main: &'a Main<S>, present: &'a Presenter<'a>) -> Self {
        Self::new(&main.owner, main.session.borrow(), present)
    }

    fn new(owner: &'a Window, session: &'a Session, present: &'a Presenter<'a>) -> Self {
        Self {
            owner,
            session,
            present,
            state: Mutex::default(),
        }
    }

    fn authorize(&self, caller: &Window) -> Result<std::sync::MutexGuard<'_, State<'a>>> {
        // A recycled HWND or a second window with the same label is insufficient.
        if !std::ptr::eq(self.owner, caller) {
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
        execute: impl FnOnce(Listing<'a>, &dyn Fn(&str) -> bool) -> Result<Value>,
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

#[cfg(test)]
mod tests;

#[cfg(test)]
mod wire_tls;
