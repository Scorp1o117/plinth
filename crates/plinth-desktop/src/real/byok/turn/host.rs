//! Host lifecycle wiring from the real main WebView owner to HostTurns.
//! The lifecycle creates one Main/Session per WebView and one HostTurns for
//! that exact Main. Callers receive a TurnInstance only from this host state;
//! no IPC command or renderer-supplied label/HWND can construct one.
use super::{presenter, HostTurns, Live, Main, Result, Session, Window, STALE, STORE};
use std::sync::{Arc, Mutex};

pub(crate) type NativePresenter = fn(usize, &[u16], Live) -> Option<Vec<u16>>;

// The production factory deliberately goes through HostTurns::new_native so
// the existing native confirmation UI is wired to the same lifecycle Main.
fn native_turns(main: Arc<Main>, _: NativePresenter) -> Arc<HostTurns<NativePresenter>> {
    Arc::new(HostTurns::new_native(main))
}

#[cfg(test)]
fn make_turns<P>(main: Arc<Main>, present: P) -> Arc<HostTurns<P>>
where
    P: Fn(usize, &[u16], Live) -> Option<Vec<u16>> + Send + Sync,
{
    Arc::new(HostTurns::new(main, present))
}

#[derive(Clone)]
pub(crate) struct TurnInstance<P> {
    main: Arc<Main>,
    turns: Arc<HostTurns<P>>,
}

impl<P> TurnInstance<P> {
    pub(crate) fn owner(&self) -> Window {
        self.main.owner.clone()
    }

    pub(crate) fn main_shared(&self) -> Arc<Main> {
        self.main.clone()
    }
}

impl<P> TurnInstance<P>
where
    P: Fn(usize, &[u16], Live) -> Option<Vec<u16>> + Send + Sync,
{
    #[cfg(test)]
    pub(crate) fn prepare(&self, req: super::super::Draft) -> Result<String> {
        self.turns.prepare(&self.main.owner, req)
    }

    #[cfg(test)]
    pub(crate) fn stage(&self, req: super::super::Draft, id: String) -> Result<String> {
        self.turns.stage(&self.main.owner, req, id)
    }

    // byok_get_turn_version backing: directly returns the opaque non-empty string.
    pub(crate) fn turn_version(&self) -> Result<String> {
        self.turns.slot_version(&self.main.owner)
    }

    // byok_prepare_turn backing: passes the original Draft (with sibling
    // expectedVersion) into the guarded state transition; missing/stale token
    // returns STALE before any state change and preserves the existing ticket.
    pub(crate) fn prepare_versioned(&self, req: super::super::Draft) -> Result<String> {
        let id = plinth_runtime::settings::generate_access_key().map_err(|_| STORE)?;
        self.turns.stage_expected(&self.main.owner, req, id)
    }

    pub(crate) fn review(&self, id: &str) -> Result<String> {
        self.turns.review(&self.main.owner, id)
    }

    pub(crate) fn review_reply(&self, id: &str) -> Result<super::TurnReply> {
        self.turns.review_reply(&self.main.owner, id)
    }

    #[cfg(test)]
    pub(crate) fn review_reply_with_root(&self, id: &str, root_der: &[u8]) -> Result<super::TurnReply> {
        self.turns.review_reply_with_root(&self.main.owner, id, root_der)
    }

    pub(crate) fn cancel(&self, id: &str) -> Result<bool> {
        self.turns.cancel(&self.main.owner, id)
    }

    pub(crate) fn expire(&self, id: &str) -> Result<()> {
        self.turns.expire(id)
    }

    pub(crate) fn close(&self) -> Result<()> {
        self.turns.close(&self.main.owner)
    }

    pub(crate) fn destroy(&self) {
        self.turns.destroy();
    }

    #[cfg(test)]
    pub(crate) fn review_with<Wait>(
        &self,
        id: &str,
        post_once: impl FnOnce(&str, &str, &[u8]) -> Result<Wait>,
    ) -> Result<String>
    where
        Wait: FnOnce() -> Result<(u16, Vec<u8>)>,
    {
        self.turns.review_with(&self.main.owner, id, post_once)
    }
}

pub(crate) struct TurnHost<P> {
    current: Mutex<Option<TurnInstance<P>>>,
    present: P,
    make: fn(Arc<Main>, P) -> Arc<HostTurns<P>>,
}

impl TurnHost<NativePresenter> {
    // Existing native presenter adapter; the host keeps only this lifecycle
    // state, not a caller identity supplied by the renderer.
    pub(crate) fn new_native() -> Self {
        Self {
            current: Mutex::default(),
            present: presenter::native,
            make: native_turns,
        }
    }
}

impl<P> TurnHost<P>
where
    P: Fn(usize, &[u16], Live) -> Option<Vec<u16>> + Send + Sync + Clone,
{
    #[cfg(test)]
    pub(crate) fn new_with(present: P) -> Self {
        Self {
            current: Mutex::default(),
            present,
            make: make_turns::<P>,
        }
    }

    // Called only by the host lifecycle on webview-ready. Replacing the same
    // label destroys the previous Main/HostTurns before recording the new one.
    pub(super) fn attach(
        &self,
        webview: &str,
        window: &str,
        hwnd: usize,
        session: impl FnOnce() -> Arc<Session>,
    ) -> Result<TurnInstance<P>> {
        if webview != "main" {
            return Err(STALE);
        }
        let mut current = self.current.lock().map_err(|_| STORE)?;
        if let Some(old) = current.take() {
            old.turns.destroy();
        }
        let main = Main::attach(&mut None, webview, window, hwnd, session)?;
        let turns = (self.make)(main.clone(), self.present.clone());
        let instance = TurnInstance { main, turns };
        *current = Some(instance.clone());
        Ok(instance)
    }

    pub(crate) fn current(&self) -> Option<TurnInstance<P>> {
        self.current.lock().ok().and_then(|current| current.clone())
    }

    // The Destroyed callback carries the exact Main of its generation. Only
    // that generation is removed; an old callback never touches a replacement.
    pub(crate) fn destroy(&self, main: &Arc<Main>) {
        let retired = {
            let mut current = match self.current.lock() {
                Ok(current) => current,
                Err(poisoned) => poisoned.into_inner(),
            };
            if current.as_ref().is_some_and(|active| Arc::ptr_eq(&active.main, main)) {
                current.take()
            } else {
                None
            }
        };
        if let Some(instance) = retired {
            instance.turns.destroy();
        } else {
            main.destroy();
        }
    }
}
