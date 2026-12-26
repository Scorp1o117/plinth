//! In-memory, window-instance-scoped session registration for one confirmed custom binding.
//!
//! This is the minimal library-layer slice approved for session-only registration. It sits
//! above [`ConfirmedLocalBinding`](super::custom_binding::ConfirmedLocalBinding) and
//! [`ConfirmedHostBinding`](super::custom_binding_host::ConfirmedHostBinding):
//!
//! * A read-only confirmation alone never registers anything.
//! * [`SessionBindingRegistration::prepare`] stages one confirmed binding for the current
//!   window label/generation as an opaque offer; it is not registered yet.
//! * Only [`SessionBindingRegistration::register`] with the separate, explicit
//!   [`RegistrationConsent::Explicit`] commits it to memory, and only while that exact window
//!   generation is current.
//! * [`SessionBindingRegistration::revoke`] explicitly withdraws it and advances a revocation
//!   watermark tied to the shared confirmation ordering, so previously issued but unconsumed
//!   confirmations are invalidated too and a fresh confirmation/recheck is required;
//!   [`SessionBindingRegistration::destroy`] clears everything for that window incarnation.
//! * Offers are opaque credentials bound to their issuing session identity; register/cancel
//!   reject an offer from another session without changing local pending/registered state.
//! * A newer generation of the same label never inherits old pending/registered state; an
//!   older generation, another window label, stale offer or confirmation from a previous/
//!   destroyed/revoked generation is rejected without disturbing newer state.
//! * Cancelling a pending registration, declining consent, or a failed confirmation never
//!   registers anything.
//!
//! Nothing here is persisted, serialized, cloned, or stored in a global/static registry. It
//! does not execute or launch the selected file, grant authorization or start permission,
//! add IPC/permissions/probing, change capability policy, or infer capabilities. The only I/O
//! is the existing read-only local-binding confirmation performed by the caller before a
//! binding reaches this layer. All public summaries/debug/errors omit paths, raw descriptions,
//! engine ids, arguments and confirmation tokens.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use super::custom_binding::BindingSupport;
use super::custom_binding_host::{next_binding_sequence, ConfirmedHostBinding, HostWindow};
use super::ModelFormat;

/// Process-local unique identity for one in-memory registration session instance. It is not
/// persisted and no registry maps it back to a session.
static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

fn next_session_id() -> u64 {
    NEXT_SESSION_ID.fetch_add(1, Ordering::SeqCst)
}

/// Explicit registration consent, independent from the read-only binding confirmation.
/// A confirmation or prepared offer never registers without this separate explicit value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistrationConsent {
    /// The person explicitly asked to register this confirmed binding for this session.
    Explicit,
    /// Consent was withheld/declined; the pending registration is dropped, nothing is registered.
    Declined,
}

/// Opaque credential for one staged (not yet registered) confirmation offer, used by both
/// register and cancel. It carries the issuing session identity and its local sequence number;
/// another session with the same numeric sequence cannot consume or cancel it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct RegistrationOffer {
    session_id: u64,
    id: u64,
}

impl fmt::Debug for RegistrationOffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegistrationOffer").field("id", &self.id).finish()
    }
}

impl RegistrationOffer {
    /// Local offer sequence within its issuing session (not a cross-session identity).
    pub fn get(self) -> u64 {
        self.id
    }
}

/// Fixed, sanitized errors. No variant carries a path, label, input, description or token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionRegistrationError {
    /// The call belongs to another window label; current state is untouched.
    WrongWindow,
    /// The call belongs to an older generation; current state is untouched.
    StaleWindow,
    /// This window generation has already been destroyed.
    WindowDestroyed,
    /// The confirmation was issued for an older or destroyed window generation.
    ExpiredConfirmation,
    /// The offer handle does not match the currently staged offer.
    StaleOffer,
    /// There is no staged confirmation offer for this window generation.
    NoPendingRegistration,
    /// Explicit consent was not given; the staged offer was consumed and nothing registered.
    ConsentRequired,
    /// The offer was issued by another `SessionBindingRegistration` instance.
    WrongSession,
    /// This window generation already has an in-memory registration; revoke it first.
    AlreadyRegistered,
}

impl fmt::Display for SessionRegistrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::WrongWindow => "this session registration belongs to another window",
            Self::StaleWindow => "this window generation is no longer current",
            Self::WindowDestroyed => "this window generation has been destroyed",
            Self::ExpiredConfirmation => {
                "this confirmation is no longer valid for the current window; confirm again"
            }
            Self::StaleOffer => "this registration offer is no longer current",
            Self::NoPendingRegistration => "there is no pending registration for this window",
            Self::ConsentRequired => {
                "explicit registration consent is required; nothing was registered"
            }
            Self::WrongSession => "this registration offer belongs to another session",
            Self::AlreadyRegistered => {
                "this window already has a session registration; revoke it first"
            }
        })
    }
}

impl std::error::Error for SessionRegistrationError {}

/// Safe summary of one current-window in-memory registration. It keeps all authority/start
/// flags false, states that nothing is persistent, and omits paths/raw descriptions/engines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRegistrationSummary {
    pub format: ModelFormat,
    pub declared: bool,
    pub support: BindingSupport,
    pub trust_external: bool,
    pub loadable: bool,
    pub registered: bool,
    pub persistent: bool,
    pub authorized: bool,
    pub executed: bool,
    pub started: bool,
    pub description_sha256: String,
    pub selected_file_sha256: String,
    pub selected_file_identity: String,
    pub selected_file_size: u64,
}

impl SessionRegistrationSummary {
    fn from_confirmed(confirmed: &ConfirmedHostBinding) -> Self {
        let summary = confirmed.summary();
        Self {
            format: summary.format,
            declared: summary.declared,
            support: summary.support,
            trust_external: summary.trust_external,
            // Session registration is not loadability, authorization, execution or a start.
            loadable: false,
            registered: true,
            persistent: false,
            authorized: false,
            executed: false,
            started: false,
            description_sha256: summary.description_sha256.clone(),
            selected_file_sha256: summary.selected_file_sha256.clone(),
            selected_file_identity: summary.selected_file_identity.clone(),
            selected_file_size: summary.selected_file_size,
        }
    }
}

struct PendingRegistration {
    offer: RegistrationOffer,
    generation: u64,
    confirmed: ConfirmedHostBinding,
}

struct RegisteredBinding {
    confirmed: ConfirmedHostBinding,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WindowLifecycle {
    Active,
    Destroyed,
}

enum WindowSync {
    Opened,
    Current,
    Reopened,
}

/// One window label's in-memory session registration state. Not `Clone`, not `Serialize`,
/// no persistence, no global store. Every operation is scoped to a [`HostWindow`] label and
/// strictly increasing generation; another label or older generation cannot read, revoke,
/// destroy or replace current state.
pub struct SessionBindingRegistration {
    initiating_window: String,
    session_id: u64,
    active_generation: Option<u64>,
    lifecycle: WindowLifecycle,
    next_offer: u64,
    revoked_through: u64,
    pending: Option<PendingRegistration>,
    registered: Option<RegisteredBinding>,
}

impl fmt::Debug for SessionBindingRegistration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionBindingRegistration")
            .field("active_generation", &self.active_generation)
            .field("destroyed", &(self.lifecycle == WindowLifecycle::Destroyed))
            .field("pending", &self.pending.is_some())
            .field("registered", &self.registered.is_some())
            .finish()
    }
}

impl SessionBindingRegistration {
    /// Create an empty in-memory session registration for one window label. No registration
    /// exists until an explicit [`register`](Self::register) after a prepared confirmation.
    pub fn new(initiating_window: impl Into<String>) -> Self {
        Self {
            initiating_window: initiating_window.into(),
            session_id: next_session_id(),
            active_generation: None,
            lifecycle: WindowLifecycle::Active,
            next_offer: 1,
            revoked_through: 0,
            pending: None,
            registered: None,
        }
    }

    fn next_offer(&mut self) -> RegistrationOffer {
        let offer = RegistrationOffer {
            session_id: self.session_id,
            id: self.next_offer,
        };
        self.next_offer = self.next_offer.saturating_add(1);
        offer
    }

    fn clear_state(&mut self) {
        self.pending = None;
        self.registered = None;
    }

    /// Synchronize the current window incarnation. A wrong label or older generation is
    /// rejected without touching current state (cross-window isolation and late-callback
    /// rejection). A newer same-label generation clears all old state first, so nothing is
    /// inherited. A destroyed generation stays inaccessible until a newer one arrives.
    fn sync_window(&mut self, window: &HostWindow) -> Result<WindowSync, SessionRegistrationError> {
        if window.label() != self.initiating_window {
            return Err(SessionRegistrationError::WrongWindow);
        }
        match self.active_generation {
            None => {
                self.active_generation = Some(window.generation());
                self.lifecycle = WindowLifecycle::Active;
                self.clear_state();
                Ok(WindowSync::Opened)
            }
            Some(generation) if window.generation() == generation => match self.lifecycle {
                WindowLifecycle::Active => Ok(WindowSync::Current),
                WindowLifecycle::Destroyed => Err(SessionRegistrationError::WindowDestroyed),
            },
            Some(generation) if window.generation() > generation => {
                self.active_generation = Some(window.generation());
                self.lifecycle = WindowLifecycle::Active;
                self.clear_state();
                Ok(WindowSync::Reopened)
            }
            Some(_) => Err(SessionRegistrationError::StaleWindow),
        }
    }

    /// Stage one read-only confirmed binding for the current window generation without
    /// registering it. The confirmation must belong to this window's current generation and
    /// must be issued after the latest explicit revoke/destroy watermark: a confirmation from
    /// the same label's newer generation clears old state and is staged for that new generation;
    /// a confirmation from an older, destroyed or pre-revocation state returns
    /// [`SessionRegistrationError::ExpiredConfirmation`]. A pending offer is superseded by a
    /// newer prepared offer; an already registered window must be explicitly revoked first.
    pub fn prepare(
        &mut self,
        confirmed: ConfirmedHostBinding,
    ) -> Result<RegistrationOffer, SessionRegistrationError> {
        let window = confirmed.window();
        match self.sync_window(&window) {
            Ok(_) => {}
            Err(SessionRegistrationError::WrongWindow) => {
                return Err(SessionRegistrationError::WrongWindow)
            }
            Err(SessionRegistrationError::StaleWindow)
            | Err(SessionRegistrationError::WindowDestroyed) => {
                return Err(SessionRegistrationError::ExpiredConfirmation)
            }
            Err(error) => return Err(error),
        }
        if confirmed.issued_sequence() <= self.revoked_through {
            return Err(SessionRegistrationError::ExpiredConfirmation);
        }
        if self.registered.is_some() {
            return Err(SessionRegistrationError::AlreadyRegistered);
        }
        let offer = self.next_offer();
        self.pending = Some(PendingRegistration {
            offer,
            generation: window.generation(),
            confirmed,
        });
        Ok(offer)
    }

    /// Commit the staged confirmation to in-memory registration for this exact window
    /// generation and offer. Requires the separate explicit [`RegistrationConsent::Explicit`];
    /// `Declined` consumes the staged offer and returns [`ConsentRequired`] with nothing
    /// registered. A wrong/stale window or mismatched offer never registers and does not
    /// disturb current state; a matching failed/declined attempt cannot be retried.
    pub fn register(
        &mut self,
        window: &HostWindow,
        offer: RegistrationOffer,
        consent: RegistrationConsent,
    ) -> Result<SessionRegistrationSummary, SessionRegistrationError> {
        if offer.session_id != self.session_id {
            return Err(SessionRegistrationError::WrongSession);
        }
        self.sync_window(window)?;
        let matches = matches!(
            &self.pending,
            Some(pending)
                if pending.offer == offer && pending.generation == window.generation()
        );
        if !matches {
            return Err(if self.pending.is_some() {
                SessionRegistrationError::StaleOffer
            } else {
                SessionRegistrationError::NoPendingRegistration
            });
        }
        let pending = self.pending.take().expect("matched pending above");
        if consent != RegistrationConsent::Explicit {
            return Err(SessionRegistrationError::ConsentRequired);
        }
        let summary = SessionRegistrationSummary::from_confirmed(&pending.confirmed);
        self.registered = Some(RegisteredBinding { confirmed: pending.confirmed });
        Ok(summary)
    }

    /// Cancel one staged confirmation offer for the current window without registering it.
    /// An offer mismatch or late callback leaves a newer pending/registered state untouched.
    pub fn cancel(
        &mut self,
        window: &HostWindow,
        offer: RegistrationOffer,
    ) -> Result<(), SessionRegistrationError> {
        if offer.session_id != self.session_id {
            return Err(SessionRegistrationError::WrongSession);
        }
        self.sync_window(window)?;
        let matches = matches!(
            &self.pending,
            Some(pending) if pending.offer == offer && pending.generation == window.generation()
        );
        if !matches {
            return Err(if self.pending.is_some() {
                SessionRegistrationError::StaleOffer
            } else {
                SessionRegistrationError::NoPendingRegistration
            });
        }
        self.pending = None;
        Ok(())
    }

    /// Explicitly withdraw the current window generation's session registration and any
    /// staged offer, and advance the revocation watermark so any previously confirmed but
    /// unconsumed binding is rejected as expired (a fresh confirmation/recheck is required).
    /// Repeating it on an already empty current window is harmless.
    pub fn revoke(&mut self, window: &HostWindow) -> Result<(), SessionRegistrationError> {
        self.sync_window(window)?;
        self.revoked_through = next_binding_sequence();
        self.clear_state();
        Ok(())
    }

    /// Clear everything for the current window incarnation when its real window is destroyed.
    /// A late destroy callback from an older generation is rejected without touching newer
    /// state; a newer generation starts empty and never inherits the previous registration.
    pub fn destroy(&mut self, window: &HostWindow) -> Result<(), SessionRegistrationError> {
        if window.label() != self.initiating_window {
            return Err(SessionRegistrationError::WrongWindow);
        }
        match self.active_generation {
            None => {
                self.active_generation = Some(window.generation());
                self.lifecycle = WindowLifecycle::Destroyed;
                self.revoked_through = next_binding_sequence();
                self.clear_state();
                Ok(())
            }
            Some(generation) if window.generation() == generation => {
                if self.lifecycle == WindowLifecycle::Destroyed {
                    return Ok(());
                }
                self.lifecycle = WindowLifecycle::Destroyed;
                self.revoked_through = next_binding_sequence();
                self.clear_state();
                Ok(())
            }
            Some(generation) if window.generation() > generation => {
                // A newer window incarnation was destroyed before this session saw it: drop
                // any old state and leave the newest generation destroyed/empty.
                self.active_generation = Some(window.generation());
                self.lifecycle = WindowLifecycle::Destroyed;
                self.revoked_through = next_binding_sequence();
                self.clear_state();
                Ok(())
            }
            Some(_) => Err(SessionRegistrationError::StaleWindow),
        }
    }

    /// Current window generation's safe registration summary, or `None` when this window
    /// generation has no in-memory registration. Wrong labels and older generations are
    /// rejected without exposing or changing newer state.
    pub fn registered(
        &mut self,
        window: &HostWindow,
    ) -> Result<Option<SessionRegistrationSummary>, SessionRegistrationError> {
        self.sync_window(window)?;
        Ok(self
            .registered
            .as_ref()
            .map(|registration| SessionRegistrationSummary::from_confirmed(&registration.confirmed)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::custom_binding::BindingError;
    use crate::contract::custom_binding_host::{HostBindingSession, HostBindingError};
    use crate::contract::ModelFormat;
    use std::fs;
    use std::path::PathBuf;

    const MAIN: &str = "main";
    const OTHER: &str = "other-window";
    const DESC_A: &str = r#"{"schema":1,"contract":"plinth.engine/v1","engine_id":"session-fixture","executable":"bin/PRIVATE-REL-EXEC","args":["--model","{model}","--port","{port}"],"formats":["gguf"]}"#;
    const DESC_B: &str = r#"{"schema":1,"contract":"plinth.engine/v1","engine_id":"session-fixture","executable":"bin/PRIVATE-REL-EXEC-B","args":["--model","{model}","--port","{port}","--host","{loopback}"],"formats":["gguf","basalt_pack"]}"#;

    fn main_window() -> HostWindow {
        HostWindow::new(MAIN, 1)
    }

    fn reopened_main() -> HostWindow {
        HostWindow::new(MAIN, 2)
    }

    fn other_window() -> HostWindow {
        HostWindow::new(OTHER, 1)
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        exe: PathBuf,
        exe_bytes: Vec<u8>,
    }

    impl Fixture {
        fn new(bytes: &[u8]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let exe = dir.path().join("PRIVATE-INERT-EXECUTABLE");
            fs::write(&exe, bytes).unwrap();
            Self {
                _dir: dir,
                exe,
                exe_bytes: bytes.to_vec(),
            }
        }
    }

    fn confirm_binding(
        host: &mut HostBindingSession,
        window: &HostWindow,
        fixture: &Fixture,
        description: &str,
        format: ModelFormat,
    ) -> Result<ConfirmedHostBinding, HostBindingError> {
        let ticket = host.begin_selection(window, description, format, None)?;
        let offer = host.complete_selection(window, ticket, Some(&fixture.exe))?;
        host.confirm_binding(window, offer.handle, description, format)
    }

    fn confirmed(
        host: &mut HostBindingSession,
        window: &HostWindow,
        fixture: &Fixture,
        description: &str,
    ) -> ConfirmedHostBinding {
        confirm_binding(host, window, fixture, description, ModelFormat::Gguf).unwrap()
    }

    #[test]
    fn confirmation_alone_never_registers_and_explicit_consent_is_separate() {
        let fixture = Fixture::new(b"inert fixture bytes one");
        let window = main_window();
        let mut host = HostBindingSession::new(MAIN);
        let mut registrations = SessionBindingRegistration::new(MAIN);

        // Old read-only confirm returns only a summary and never creates a registration.
        let ticket = host
            .begin_selection(&window, DESC_A, ModelFormat::Gguf, None)
            .unwrap();
        let offer = host
            .complete_selection(&window, ticket, Some(&fixture.exe))
            .unwrap();
        let summary = host
            .confirm(&window, offer.handle, DESC_A, ModelFormat::Gguf)
            .unwrap();
        assert_eq!(summary.registered, false);
        assert_eq!(registrations.registered(&window).unwrap(), None);

        let bound = confirmed(&mut host, &window, &fixture, DESC_A);
        assert_eq!(registrations.registered(&window).unwrap(), None);
        let staged = registrations.prepare(bound).unwrap();
        assert_eq!(
            registrations.registered(&window).unwrap(),
            None,
            "preparing a confirmed binding is not registration"
        );

        // Declining independent consent consumes the offer and registers nothing.
        assert_eq!(
            registrations.register(
                &window,
                staged,
                RegistrationConsent::Declined
            ),
            Err(SessionRegistrationError::ConsentRequired)
        );
        assert_eq!(registrations.registered(&window).unwrap(), None);
        assert_eq!(
            registrations.register(
                &window,
                staged,
                RegistrationConsent::Explicit
            ),
            Err(SessionRegistrationError::NoPendingRegistration),
            "a declined attempt cannot be replayed"
        );

        let bound = confirmed(&mut host, &window, &fixture, DESC_A);
        let staged = registrations.prepare(bound).unwrap();
        let registered = registrations
            .register(&window, staged, RegistrationConsent::Explicit)
            .unwrap();
        assert_eq!(registered.format, ModelFormat::Gguf);
        assert!(registered.declared);
        assert_eq!(registered.support, BindingSupport::Unknown);
        assert!(registered.trust_external);
        assert!(!registered.loadable);
        assert!(registered.registered);
        assert!(!registered.persistent);
        assert!(!registered.authorized);
        assert!(!registered.executed);
        assert!(!registered.started);
        assert_eq!(registered.selected_file_size, fixture.exe_bytes.len() as u64);
        assert_eq!(registered.description_sha256.len(), 64);
        assert_eq!(registered.selected_file_sha256.len(), 64);

        let current = registrations.registered(&window).unwrap().unwrap();
        assert_eq!(current, registered);

        let debug = format!(
            "{registrations:?} {registered:?} {:?}",
            staged
        );
        for raw in [
            fixture.exe.to_string_lossy().as_ref(),
            DESC_A,
            "PRIVATE-REL-EXEC",
            "session-fixture",
            "--model",
            "{model}",
        ] {
            assert!(!debug.contains(raw), "registration debug leaked {raw}: {debug}");
        }
    }

    #[test]
    fn failed_or_cancelled_confirmation_and_cancelled_offer_never_register() {
        let fixture = Fixture::new(b"inert fixture bytes two");
        let window = main_window();
        let mut host = HostBindingSession::new(MAIN);
        let mut registrations = SessionBindingRegistration::new(MAIN);

        // Cancelled native picker: no confirmation exists, nothing can be staged/registered.
        let ticket = host
            .begin_selection(&window, DESC_A, ModelFormat::Gguf, None)
            .unwrap();
        assert_eq!(
            host.complete_selection(&window, ticket, None),
            Err(HostBindingError::Cancelled)
        );
        assert_eq!(registrations.registered(&window).unwrap(), None);

        // Confirmation failure (file changed after selecting) also leaves nothing to register.
        let ticket = host
            .begin_selection(&window, DESC_A, ModelFormat::Gguf, None)
            .unwrap();
        let offer = host
            .complete_selection(&window, ticket, Some(&fixture.exe))
            .unwrap();
        fs::write(&fixture.exe, b"changed inert fixture bytes").unwrap();
        assert_eq!(
            host.confirm_binding(&window, offer.handle, DESC_A, ModelFormat::Gguf)
                .unwrap_err(),
            HostBindingError::Binding(BindingError::FileChanged)
        );
        assert_eq!(registrations.registered(&window).unwrap(), None);

        // Restore inert content, confirm successfully, but cancel the staged registration.
        fs::write(&fixture.exe, &fixture.exe_bytes).unwrap();
        let bound = confirmed(&mut host, &window, &fixture, DESC_A);
        let staged = registrations.prepare(bound).unwrap();
        registrations.cancel(&window, staged).unwrap();
        assert_eq!(registrations.registered(&window).unwrap(), None);
        assert_eq!(
            registrations.register(&window, staged, RegistrationConsent::Explicit),
            Err(SessionRegistrationError::NoPendingRegistration)
        );
    }

    #[test]
    fn revoke_clears_current_registration_and_allows_a_fresh_confirmed_flow() {
        let fixture = Fixture::new(b"inert fixture bytes three");
        let window = main_window();
        let mut host = HostBindingSession::new(MAIN);
        let mut registrations = SessionBindingRegistration::new(MAIN);

        let staged = registrations
            .prepare(confirmed(&mut host, &window, &fixture, DESC_A))
            .unwrap();
        registrations
            .register(&window, staged, RegistrationConsent::Explicit)
            .unwrap();
        assert!(registrations.registered(&window).unwrap().is_some());

        registrations.revoke(&window).unwrap();
        assert_eq!(registrations.registered(&window).unwrap(), None);
        // Revoke is idempotent while the same window generation is current.
        registrations.revoke(&window).unwrap();
        assert_eq!(
            registrations.register(&window, staged, RegistrationConsent::Explicit),
            Err(SessionRegistrationError::NoPendingRegistration)
        );

        // A fresh confirmation and explicit consent may register again in the same instance.
        let staged = registrations
            .prepare(confirmed(&mut host, &window, &fixture, DESC_B))
            .unwrap();
        let registered = registrations
            .register(&window, staged, RegistrationConsent::Explicit)
            .unwrap();
        assert_eq!(registered.format, ModelFormat::Gguf);
        assert!(registered.declared);
        assert_eq!(registered.support, BindingSupport::Unknown);
    }

    #[test]
    fn same_label_reopen_does_not_inherit_and_rejects_late_callbacks() {
        let fixture = Fixture::new(b"inert fixture bytes four");
        let first = main_window();
        let second = reopened_main();
        let mut host = HostBindingSession::new(MAIN);
        let mut registrations = SessionBindingRegistration::new(MAIN);

        // Keep one old confirmation for the expiry check and register another gen-1 binding.
        let old_confirmation = confirmed(&mut host, &first, &fixture, DESC_A);
        let staged = registrations
            .prepare(confirmed(&mut host, &first, &fixture, DESC_A))
            .unwrap();
        registrations
            .register(&first, staged, RegistrationConsent::Explicit)
            .unwrap();
        assert!(registrations.registered(&first).unwrap().is_some());

        // Gen-2 confirmation arrives: old registration is cleared and not inherited.
        let second_confirmation = confirmed(&mut host, &second, &fixture, DESC_B);
        let second_offer = registrations.prepare(second_confirmation).unwrap();
        assert_eq!(
            registrations.registered(&second).unwrap(),
            None,
            "a reopened same-label window must not inherit the old registration"
        );

        // Old confirmation/offers/window callbacks are rejected without touching gen-2 state.
        assert_eq!(
            registrations.prepare(old_confirmation),
            Err(SessionRegistrationError::ExpiredConfirmation)
        );
        assert_eq!(
            registrations.register(&first, staged, RegistrationConsent::Explicit),
            Err(SessionRegistrationError::StaleWindow)
        );
        assert_eq!(
            registrations.registered(&first),
            Err(SessionRegistrationError::StaleWindow)
        );
        assert_eq!(
            registrations.revoke(&first),
            Err(SessionRegistrationError::StaleWindow)
        );
        assert_eq!(
            registrations.destroy(&first),
            Err(SessionRegistrationError::StaleWindow)
        );

        // Gen-2 registration works with its own explicit consent; late gen-1 destroy/cancel
        // cannot clear or consume it.
        let current = registrations
            .register(&second, second_offer, RegistrationConsent::Explicit)
            .unwrap();
        assert!(current.registered && !current.authorized && !current.persistent);
        assert_eq!(
            registrations.destroy(&first),
            Err(SessionRegistrationError::StaleWindow)
        );
        assert_eq!(
            registrations.cancel(&first, staged),
            Err(SessionRegistrationError::StaleWindow)
        );
        assert!(registrations.registered(&second).unwrap().is_some());
    }

    #[test]
    fn destroy_clears_current_state_and_expires_old_confirmations() {
        let fixture = Fixture::new(b"inert fixture bytes five");
        let first = main_window();
        let second = reopened_main();
        let mut host = HostBindingSession::new(MAIN);
        let mut registrations = SessionBindingRegistration::new(MAIN);

        let old_confirmation = confirmed(&mut host, &first, &fixture, DESC_A);
        let staged = registrations
            .prepare(confirmed(&mut host, &first, &fixture, DESC_A))
            .unwrap();
        registrations
            .register(&first, staged, RegistrationConsent::Explicit)
            .unwrap();
        registrations.destroy(&first).unwrap();
        assert_eq!(
            registrations.registered(&first),
            Err(SessionRegistrationError::WindowDestroyed)
        );
        assert_eq!(
            registrations.prepare(old_confirmation),
            Err(SessionRegistrationError::ExpiredConfirmation)
        );
        // Destroy is harmless when repeated for the already-destroyed current generation.
        registrations.destroy(&first).unwrap();

        // A newer generation starts empty, does not inherit, and can register after explicit
        // consent; a late destroy from the old generation cannot clear it.
        let second_offer = registrations
            .prepare(confirmed(&mut host, &second, &fixture, DESC_A))
            .unwrap();
        assert_eq!(registrations.registered(&second).unwrap(), None);
        registrations
            .register(&second, second_offer, RegistrationConsent::Explicit)
            .unwrap();
        assert_eq!(
            registrations.destroy(&first),
            Err(SessionRegistrationError::StaleWindow)
        );
        assert!(registrations.registered(&second).unwrap().is_some());
    }

    #[test]
    fn stale_offer_and_already_registered_do_not_disturb_current_state() {
        let fixture = Fixture::new(b"inert fixture bytes seven");
        let window = main_window();
        let mut host = HostBindingSession::new(MAIN);
        let mut registrations = SessionBindingRegistration::new(MAIN);

        let first = registrations
            .prepare(confirmed(&mut host, &window, &fixture, DESC_A))
            .unwrap();
        let second = registrations
            .prepare(confirmed(&mut host, &window, &fixture, DESC_B))
            .unwrap();
        assert_ne!(first, second);
        assert_eq!(
            registrations.register(&window, first, RegistrationConsent::Explicit),
            Err(SessionRegistrationError::StaleOffer)
        );
        // The stale callback did not consume or replace the newer pending offer.
        let registered = registrations
            .register(&window, second, RegistrationConsent::Explicit)
            .unwrap();
        assert_eq!(registrations.registered(&window).unwrap(), Some(registered));

        // A new confirmation cannot silently overwrite an active registration.
        assert_eq!(
            registrations.prepare(confirmed(&mut host, &window, &fixture, DESC_A)),
            Err(SessionRegistrationError::AlreadyRegistered)
        );
        assert!(registrations.registered(&window).unwrap().is_some());
    }

    #[test]
    fn revoke_invalidates_unconsumed_confirmations_and_requires_fresh_confirmation() {
        let fixture = Fixture::new(b"inert fixture bytes eight");
        let window = main_window();
        let mut host = HostBindingSession::new(MAIN);
        let mut registrations = SessionBindingRegistration::new(MAIN);

        // A confirmation issued before revoke but never prepared must be invalidated by revoke.
        let unconsumed_before_revoke = confirmed(&mut host, &window, &fixture, DESC_A);
        let staged_before_revoke = registrations
            .prepare(confirmed(&mut host, &window, &fixture, DESC_A))
            .unwrap();
        registrations.revoke(&window).unwrap();
        assert_eq!(
            registrations.prepare(unconsumed_before_revoke),
            Err(SessionRegistrationError::ExpiredConfirmation)
        );
        assert_eq!(
            registrations.register(&window, staged_before_revoke, RegistrationConsent::Explicit),
            Err(SessionRegistrationError::NoPendingRegistration)
        );
        assert_eq!(registrations.registered(&window).unwrap(), None);

        // A confirmation/recheck performed after revoke is fresh and can register.
        let fresh_offer = registrations
            .prepare(confirmed(&mut host, &window, &fixture, DESC_A))
            .unwrap();
        let registered = registrations
            .register(&window, fresh_offer, RegistrationConsent::Explicit)
            .unwrap();
        assert!(registered.registered && !registered.persistent && !registered.authorized);

        // Revoking again invalidates a confirmation held across the second revocation too.
        let unconsumed_second = confirmed(&mut host, &window, &fixture, DESC_B);
        registrations.revoke(&window).unwrap();
        assert_eq!(registrations.registered(&window).unwrap(), None);
        assert_eq!(
            registrations.prepare(unconsumed_second),
            Err(SessionRegistrationError::ExpiredConfirmation)
        );
        let fresh_offer = registrations
            .prepare(confirmed(&mut host, &window, &fixture, DESC_B))
            .unwrap();
        assert!(registrations
            .register(&window, fresh_offer, RegistrationConsent::Explicit)
            .is_ok());
    }

    #[test]
    fn offers_are_bound_to_issuing_session_across_same_sequence_numbers() {
        let fixture = Fixture::new(b"inert fixture bytes nine");
        let window = main_window();
        let mut host_a = HostBindingSession::new(MAIN);
        let mut session_a = SessionBindingRegistration::new(MAIN);
        let offer_a = session_a
            .prepare(confirmed(&mut host_a, &window, &fixture, DESC_A))
            .unwrap();
        let mut host_b = HostBindingSession::new(MAIN);
        let mut session_b = SessionBindingRegistration::new(MAIN);
        let offer_b = session_b
            .prepare(confirmed(&mut host_b, &window, &fixture, DESC_A))
            .unwrap();
        assert_eq!(offer_a.get(), 1);
        assert_eq!(offer_b.get(), 1);
        assert_ne!(offer_a, offer_b, "same numeric sequence in another session is a distinct credential");

        // Foreign registration/cancel credentials are rejected without consuming session B's
        // pending offer or registering anything.
        assert_eq!(
            session_b.register(&window, offer_a, RegistrationConsent::Explicit),
            Err(SessionRegistrationError::WrongSession)
        );
        assert_eq!(
            session_b.cancel(&window, offer_a),
            Err(SessionRegistrationError::WrongSession)
        );
        assert_eq!(session_b.registered(&window).unwrap(), None);
        let registered_b = session_b
            .register(&window, offer_b, RegistrationConsent::Explicit)
            .unwrap();
        assert_eq!(session_b.registered(&window).unwrap(), Some(registered_b));
        assert_eq!(
            session_b.cancel(&window, offer_a),
            Err(SessionRegistrationError::WrongSession)
        );
        assert!(session_b.registered(&window).unwrap().is_some());

        // Session A's own credential still works for its own independent pending/confirmation.
        assert!(session_a
            .register(&window, offer_a, RegistrationConsent::Explicit)
            .is_ok());

        // After a cross-session rejection, a fresh confirmation in B can still register.
        session_b.revoke(&window).unwrap();
        let fresh_b = session_b
            .prepare(confirmed(&mut host_b, &window, &fixture, DESC_B))
            .unwrap();
        assert_eq!(fresh_b.get(), 2);
        assert!(session_b
            .register(&window, fresh_b, RegistrationConsent::Explicit)
            .is_ok());
    }

    #[test]
    fn same_label_rebuild_with_recreated_session_rejects_old_offer_and_confirmation() {
        let fixture = Fixture::new(b"inert fixture bytes ten");
        let first = main_window();
        let second = reopened_main();
        let mut host_old = HostBindingSession::new(MAIN);
        let mut old_session = SessionBindingRegistration::new(MAIN);
        let old_confirmation = confirmed(&mut host_old, &first, &fixture, DESC_A);
        let old_offer = old_session
            .prepare(confirmed(&mut host_old, &first, &fixture, DESC_A))
            .unwrap();

        // Recreated same-label session at generation 2 starts empty and rejects the old
        // session's offer/confirmation without consuming its own fresh pending offer.
        let mut host_new = HostBindingSession::new(MAIN);
        let mut new_session = SessionBindingRegistration::new(MAIN);
        let fresh_offer = new_session
            .prepare(confirmed(&mut host_new, &second, &fixture, DESC_B))
            .unwrap();
        assert_eq!(new_session.registered(&second).unwrap(), None);
        assert_eq!(
            new_session.register(&second, old_offer, RegistrationConsent::Explicit),
            Err(SessionRegistrationError::WrongSession)
        );
        assert_eq!(
            new_session.cancel(&second, old_offer),
            Err(SessionRegistrationError::WrongSession)
        );
        assert_eq!(
            new_session.prepare(old_confirmation),
            Err(SessionRegistrationError::ExpiredConfirmation)
        );
        let registered = new_session
            .register(&second, fresh_offer, RegistrationConsent::Explicit)
            .unwrap();
        assert_eq!(new_session.registered(&second).unwrap(), Some(registered));
    }

    #[test]
    fn cross_window_isolation_rejects_other_labels_without_touching_main() {
        let fixture = Fixture::new(b"inert fixture bytes six");
        let main = main_window();
        let other = other_window();
        let mut host_main = HostBindingSession::new(MAIN);
        let mut host_other = HostBindingSession::new(OTHER);
        let mut registrations = SessionBindingRegistration::new(MAIN);

        let staged = registrations
            .prepare(confirmed(&mut host_main, &main, &fixture, DESC_A))
            .unwrap();
        let registered = registrations
            .register(&main, staged, RegistrationConsent::Explicit)
            .unwrap();

        let other_confirmation = confirmed(&mut host_other, &other, &fixture, DESC_A);
        assert_eq!(
            registrations.prepare(other_confirmation),
            Err(SessionRegistrationError::WrongWindow)
        );
        assert_eq!(
            registrations.registered(&other),
            Err(SessionRegistrationError::WrongWindow)
        );
        assert_eq!(
            registrations.revoke(&other),
            Err(SessionRegistrationError::WrongWindow)
        );
        assert_eq!(
            registrations.destroy(&other),
            Err(SessionRegistrationError::WrongWindow)
        );
        assert_eq!(
            registrations.register(&other, staged, RegistrationConsent::Explicit),
            Err(SessionRegistrationError::WrongWindow)
        );
        assert_eq!(registrations.registered(&main).unwrap(), Some(registered));
    }
}
