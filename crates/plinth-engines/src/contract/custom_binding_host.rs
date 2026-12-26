//! Host-side short-lived session adapter for local executable binding.
//!
//! This is the independently testable host layer above [`crate::contract::custom_binding`].
//! It is the fallback deliverable for the first desktop-consumer slice: the existing desktop
//! picker commands take only `AppHandle` and return paths to the frontend, and custom commands
//! are globally registered without a per-window capability manifest. No new IPC command,
//! permission, capability, Tauri dependency, persistence or launch path is added here.
//!
//! A future desktop wrapper must itself open the native picker from the initiating window and
//! pass the chosen path directly to [`HostBindingSession::complete_selection`] in the host.
//! The frontend never supplies a path: `begin_selection` takes only description/format/observed
//! facts, and the chosen path is held privately inside the [`LocalBindingPlan`] only until the
//! single confirmation, cancellation, invalidation, window mismatch or drop. All public values,
//! debug output, errors and summaries exclude the path, description text, executable and args.
//!
//! The session enforces one configured initiating window label with a monotonically increasing
//! window generation (so closing and reopening the same window label revokes all old tickets,
//! handles and late callbacks), one active selection/plan at a time, stale selection tickets
//! and plan handles, explicit cancel/invalidate, and one rechecking confirmation. It does not
//! register, authorize, execute, persist or start anything; summaries explicitly report
//! registered/authorized/executed/started/loadable as false and trust as external.

use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use super::custom::Description;
use super::custom_binding::{
    BindingError, BindingSupport, BindingSummary, ConfirmedLocalBinding, LocalBindingPlan,
};
use super::{Capabilities, ModelFormat};

/// Opaque identifier for one pending native-picker attempt. Numeric only, no path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SelectionTicket(u64);

impl SelectionTicket {
    pub fn get(self) -> u64 {
        self.0
    }
}

/// Opaque identifier for one host-held binding plan. Numeric only, no path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PlanHandle(u64);

impl PlanHandle {
    pub fn get(self) -> u64 {
        self.0
    }
}

/// Identity of one window incarnation: its label plus a host-supplied generation that must be
/// strictly increasing every time that label is opened/reopened. A newer generation revokes
/// old pending tickets/handles and makes late callbacks from older generations stale; an older
/// generation can never clear or use a newer generation's state. It carries no path.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HostWindow {
    label: String,
    generation: u64,
}

impl HostWindow {
    pub fn new(label: impl Into<String>, generation: u64) -> Self {
        Self { label: label.into(), generation }
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
}

/// Safe host-facing summary. It deliberately contains no path, raw description, engine id,
/// executable, args, confirmation token, or capability diagnostic text. Every authority / launch
/// flag is explicitly false and trust is external.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostBindingSummary {
    pub format: ModelFormat,
    pub declared: bool,
    pub support: BindingSupport,
    pub trust_external: bool,
    pub loadable: bool,
    pub registered: bool,
    pub authorized: bool,
    pub executed: bool,
    pub started: bool,
    pub description_sha256: String,
    pub selected_file_sha256: String,
    pub selected_file_identity: String,
    pub selected_file_size: u64,
}

impl HostBindingSummary {
    fn from_binding(summary: &BindingSummary) -> Self {
        Self {
            format: summary.format,
            declared: summary.declared,
            support: summary.support,
            trust_external: summary.trust == super::ManifestTrust::External,
            loadable: false,
            registered: false,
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

/// Pending offer returned to the host UI: opaque handle plus safe summary, never a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostBindingOffer {
    pub handle: PlanHandle,
    pub summary: HostBindingSummary,
}

/// Process-local monotonic ordering shared by confirmation issuance and explicit session
/// revocation. It stores no binding data and is not persistent; it only lets revocations
/// reject confirmations issued before the revocation while accepting confirmations issued after.
static NEXT_BINDING_SEQUENCE: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_binding_sequence() -> u64 {
    NEXT_BINDING_SEQUENCE.fetch_add(1, Ordering::SeqCst)
}

/// One completed read-only confirmation bound to the window instance that performed it.
/// It contains no path in its public surface and never registers, authorizes, executes or
/// persists anything by itself; an explicit independent consent through the session
/// registration layer is still required before any in-memory session registration exists.
pub struct ConfirmedHostBinding {
    summary: HostBindingSummary,
    confirmed: ConfirmedLocalBinding,
    window_label: String,
    window_generation: u64,
    issued_sequence: u64,
}

impl fmt::Debug for ConfirmedHostBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConfirmedHostBinding")
            .field("window_label", &self.window_label)
            .field("window_generation", &self.window_generation)
            .field("summary", &self.summary)
            .finish()
    }
}

impl ConfirmedHostBinding {
    /// Safe host summary; no path, raw description, engine id or arguments.
    pub fn summary(&self) -> &HostBindingSummary {
        &self.summary
    }

    /// The underlying read-only confirmed local binding. It is not authorization or registration.
    pub fn confirmed(&self) -> &ConfirmedLocalBinding {
        &self.confirmed
    }

    /// Window label/generation this confirmation was made for. A confirmation cannot be used
    /// to satisfy a newer or destroyed window generation in the session registration layer.
    pub fn window(&self) -> HostWindow {
        HostWindow::new(self.window_label.clone(), self.window_generation)
    }

    pub fn window_label(&self) -> &str {
        &self.window_label
    }

    pub fn window_generation(&self) -> u64 {
        self.window_generation
    }

    /// Process-local issuance order used by the session registration layer to invalidate
    /// confirmations that predate an explicit revocation. Numeric and non-sensitive.
    pub(crate) fn issued_sequence(&self) -> u64 {
        self.issued_sequence
    }
}

/// Fixed, sanitized host errors. No variant carries a path, window label, description or input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostBindingError {
    WrongWindow,
    StaleWindow,
    StaleSelection,
    NoPendingSelection,
    Cancelled,
    Binding(BindingError),
}

impl HostBindingError {
    pub fn requires_reselect(self) -> bool {
        match self {
            Self::Binding(error) => error.requires_reselect(),
            Self::WrongWindow
            | Self::StaleWindow
            | Self::StaleSelection
            | Self::NoPendingSelection
            | Self::Cancelled => true,
        }
    }
}

impl fmt::Display for HostBindingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongWindow => {
                f.write_str("this binding selection belongs to another window; choose the executable again")
            }
            Self::StaleWindow => {
                f.write_str("this window was closed or replaced; choose the executable again")
            }
            Self::StaleSelection => {
                f.write_str("this binding selection is no longer current; choose the executable again")
            }
            Self::NoPendingSelection => {
                f.write_str("there is no pending binding selection; choose the executable again")
            }
            Self::Cancelled => {
                f.write_str("the executable selection was cancelled; choose the executable again")
            }
            Self::Binding(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for HostBindingError {}

impl From<BindingError> for HostBindingError {
    fn from(error: BindingError) -> Self {
        Self::Binding(error)
    }
}

enum HostState {
    Idle,
    Choosing(Choosing),
    Planned(Planned),
}

struct Choosing {
    ticket: SelectionTicket,
    generation: u64,
    description: String,
    format: ModelFormat,
    observed: Option<Capabilities>,
}

struct Planned {
    handle: PlanHandle,
    generation: u64,
    plan: LocalBindingPlan,
}

enum WindowSync {
    Current,
    Opened,
    Reopened,
}

/// One host window's short-lived binding session. The path and plan live only in this session's
/// private state; summaries/offers/errors never contain either. The session is intentionally not
/// cloneable, serializable or persistent. Same-label reopen is detected through the strictly
/// increasing [`HostWindow`] generation and revokes pending state and old callbacks.
pub struct HostBindingSession {
    initiating_window: String,
    active_generation: Option<u64>,
    next_id: u64,
    state: HostState,
}

impl fmt::Debug for HostBindingSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = match self.state {
            HostState::Idle => "idle",
            HostState::Choosing(_) => "choosing",
            HostState::Planned(_) => "planned",
        };
        f.debug_struct("HostBindingSession")
            .field("state", &state)
            .finish()
    }
}

impl HostBindingSession {
    /// Create a session bound to the one initiating window label (for example the main window).
    /// Each caller must supply a [`HostWindow`] with that label and a strictly increasing
    /// generation for every open/reopen of the window.
    pub fn new(initiating_window: impl Into<String>) -> Self {
        Self {
            initiating_window: initiating_window.into(),
            active_generation: None,
            next_id: 1,
            state: HostState::Idle,
        }
    }

    fn next(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    fn clear(&mut self) {
        self.state = HostState::Idle;
    }

    fn sync_window(&mut self, window: &HostWindow) -> Result<WindowSync, HostBindingError> {
        if window.label != self.initiating_window {
            // A call from another window label invalidates the pending selection/plan.
            self.clear();
            return Err(HostBindingError::WrongWindow);
        }
        match self.active_generation {
            None => {
                self.active_generation = Some(window.generation);
                Ok(WindowSync::Opened)
            }
            Some(generation) if generation == window.generation => Ok(WindowSync::Current),
            Some(generation) if window.generation > generation => {
                // Same label reopened with a newer generation: drop all old pending state; old
                // tickets/handles/callbacks can never become valid again.
                self.clear();
                self.active_generation = Some(window.generation);
                Ok(WindowSync::Reopened)
            }
            // An older generation callback is stale and must not disturb a newer window's state.
            Some(_) => Err(HostBindingError::StaleWindow),
        }
    }

    /// Begin an explicit native-picker attempt after a successful preview. No path is accepted
    /// here; only the description/format/observed facts already previewed. A previous pending
    /// selection or plan is invalidated immediately; a new window generation also clears any old
    /// state before starting. Invalid or proven-unsupported descriptions are rejected before a
    /// picker would be opened; unknown capabilities never block.
    pub fn begin_selection(
        &mut self,
        window: &HostWindow,
        description_json: &str,
        format: ModelFormat,
        observed: Option<&Capabilities>,
    ) -> Result<SelectionTicket, HostBindingError> {
        self.sync_window(window)?;
        // A new explicit selection supersedes any previous choosing/planned state, even if the
        // new input is invalid; never let an earlier plan survive an edit.
        self.clear();
        let description = Description::import(description_json)
            .map_err(|_| HostBindingError::Binding(BindingError::InvalidDescription))?;
        let preview = description.preview(format, observed);
        if preview.support.blocks() {
            return Err(HostBindingError::Binding(BindingError::UnsupportedFormat));
        }
        let ticket = SelectionTicket(self.next());
        self.state = HostState::Choosing(Choosing {
            ticket,
            generation: window.generation,
            description: description_json.to_string(),
            format,
            observed: observed.cloned(),
        });
        Ok(ticket)
    }

    /// Complete a native-picker attempt with the path chosen by the host picker itself. The path
    /// is consumed into the host's `LocalBindingPlan` and is never returned. A stale ticket (after
    /// cancel, edit, new selection or window mismatch/reopen) is ignored without touching its path
    /// or disturbing a newer pending state; a newer same-label generation returns `StaleWindow`
    /// after clearing old state, and an older generation cannot clear newer state. `None` means
    /// the user cancelled the picker.
    pub fn complete_selection(
        &mut self,
        window: &HostWindow,
        ticket: SelectionTicket,
        chosen_executable: Option<&Path>,
    ) -> Result<HostBindingOffer, HostBindingError> {
        let sync = self.sync_window(window)?;
        if matches!(sync, WindowSync::Reopened) {
            return Err(HostBindingError::StaleWindow);
        }
        let matches = matches!(
            &self.state,
            HostState::Choosing(choosing)
                if choosing.ticket == ticket && choosing.generation == window.generation
        );
        if !matches {
            return Err(HostBindingError::StaleSelection);
        }
        let HostState::Choosing(choosing) = std::mem::replace(&mut self.state, HostState::Idle) else {
            unreachable!("matched Choosing above");
        };
        let Some(path) = chosen_executable else {
            return Err(HostBindingError::Cancelled);
        };
        let plan = LocalBindingPlan::plan(
            &choosing.description,
            choosing.format,
            path,
            choosing.observed.as_ref(),
        )
        .map_err(HostBindingError::Binding)?;
        let Some(binding_summary) = plan.summary() else {
            return Err(HostBindingError::Binding(BindingError::Consumed));
        };
        let summary = HostBindingSummary::from_binding(&binding_summary);
        let handle = PlanHandle(self.next());
        self.state = HostState::Planned(Planned {
            handle,
            generation: window.generation,
            plan,
        });
        Ok(HostBindingOffer { handle, summary })
    }

    /// Read the current host-held offer for the initiating window/generation only. A wrong-label
    /// request clears/invalidates pending state; a stale or reopened generation returns `None`
    /// (a newer generation clears old state first, an older one changes nothing); no path or plan
    /// leaves the host.
    pub fn offer(&mut self, window: &HostWindow) -> Option<HostBindingOffer> {
        match self.sync_window(window) {
            Ok(WindowSync::Current) => match &self.state {
                HostState::Planned(planned) if planned.generation == window.generation => {
                    let summary = planned.plan.summary().map(|s| HostBindingSummary::from_binding(&s))?;
                    Some(HostBindingOffer { handle: planned.handle, summary })
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// Perform the single recheck/confirmation for the same window label and generation. The
    /// current description JSON and format are rechecked against the host-held plan by
    /// `custom_binding` (full canonical description, format, file identity/length/mtime/content
    /// SHA-256 and token). Any failure consumes the plan; no retry with the same handle is
    /// possible. A stale handle or an older/other window generation is ignored without disturbing
    /// a newer plan; a newer same-label generation clears old state and returns `StaleWindow`. The
    /// returned summary is safe and explicitly non-authorizing.
    pub fn confirm(
        &mut self,
        window: &HostWindow,
        handle: PlanHandle,
        current_description_json: &str,
        current_format: ModelFormat,
    ) -> Result<HostBindingSummary, HostBindingError> {
        self.confirm_binding(window, handle, current_description_json, current_format)
            .map(|confirmed| confirmed.summary().clone())
    }

    /// Same single confirmation/recheck as [`confirm`](Self::confirm), but returns the
    /// confirmed local binding together with the window incarnation that performed it. It still
    /// does not register, authorize, execute, persist or start anything; the read-only
    /// confirmation alone must never register a binding. A separate explicit consent through
    /// [`super::custom_binding_registration::SessionBindingRegistration`] is required.
    pub fn confirm_binding(
        &mut self,
        window: &HostWindow,
        handle: PlanHandle,
        current_description_json: &str,
        current_format: ModelFormat,
    ) -> Result<ConfirmedHostBinding, HostBindingError> {
        // Reserve the ordering point before rechecking. If a revoke happens while this
        // confirmation is being computed, its sequence is earlier than the revoke's watermark
        // and the registration layer rejects it; confirmations started after a revoke sort after.
        let issued_sequence = next_binding_sequence();
        let sync = self.sync_window(window)?;
        if matches!(sync, WindowSync::Reopened) {
            return Err(HostBindingError::StaleWindow);
        }
        let matches = matches!(
            &self.state,
            HostState::Planned(planned)
                if planned.handle == handle && planned.generation == window.generation
        );
        if !matches {
            return Err(match self.state {
                HostState::Idle => HostBindingError::NoPendingSelection,
                HostState::Choosing(_) | HostState::Planned(_) => HostBindingError::StaleSelection,
            });
        }
        let HostState::Planned(mut planned) = std::mem::replace(&mut self.state, HostState::Idle) else {
            unreachable!("matched Planned above");
        };
        let Some(confirmation) = planned.plan.confirmation().map(str::to_string) else {
            return Err(HostBindingError::NoPendingSelection);
        };
        let confirmed = planned
            .plan
            .confirm(current_description_json, current_format, &confirmation)
            .map_err(HostBindingError::Binding)?;
        let summary = HostBindingSummary::from_binding(confirmed.summary());
        Ok(ConfirmedHostBinding {
            summary,
            confirmed,
            window_label: window.label().to_string(),
            window_generation: window.generation(),
            issued_sequence,
        })
    }

    /// Cancel/clear any pending selection or plan for the initiating window label. A wrong-label
    /// call clears the pending state too and returns `WrongWindow`; an older window generation is
    /// rejected with `StaleWindow` without touching newer state; a newer same-label generation has
    /// already cleared old state. Late completion/confirmation then fails stale/no-pending and
    /// cannot reuse the plan; the host path reference is dropped.
    pub fn cancel(&mut self, window: &HostWindow) -> Result<(), HostBindingError> {
        self.sync_window(window)?;
        self.clear();
        Ok(())
    }

    /// Explicit alias for edit, format change, dialog close or any other invalidation. The
    /// pending picker ticket or plan is dropped and cannot be confirmed or reused.
    pub fn invalidate(&mut self, window: &HostWindow) -> Result<(), HostBindingError> {
        self.cancel(window)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::custom_binding::BindingError;
    use super::super::{FormatSupport, Support};
    use std::fs;

    const MAIN: &str = "main";

    fn main_window() -> HostWindow {
        HostWindow::new(MAIN, 1)
    }

    fn reopened_main() -> HostWindow {
        HostWindow::new(MAIN, 2)
    }

    fn third_main() -> HostWindow {
        HostWindow::new(MAIN, 3)
    }

    fn other_window() -> HostWindow {
        HostWindow::new("other-window", 1)
    }
    const DESC_A: &str = r#"{"schema":1,"contract":"plinth.engine/v1","engine_id":"same-name","executable":"bin/PRIVATE-REL-EXEC-A","args":["--model","{model}","--port","{port}"],"formats":["gguf"]}"#;
    const DESC_B: &str = r#"{"schema":1,"contract":"plinth.engine/v1","engine_id":"same-name","executable":"bin/PRIVATE-REL-EXEC-B","args":["--model","{model}","--port","{port}","--host","{loopback}"],"formats":["gguf","basalt_pack"]}"#;

    struct Fixture {
        _dir: tempfile::TempDir,
        path: std::path::PathBuf,
    }

    impl Fixture {
        fn new(name: &str, bytes: &[u8]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(name);
            fs::write(&path, bytes).unwrap();
            Self { _dir: dir, path }
        }

        fn bytes(&self) -> Vec<u8> {
            fs::read(&self.path).unwrap()
        }
    }

    fn offer_for(session: &mut HostBindingSession, fixture: &Fixture) -> HostBindingOffer {
        let window = main_window();
        let ticket = session.begin_selection(&window, DESC_A, ModelFormat::Gguf, None).unwrap();
        session.complete_selection(&window, ticket, Some(&fixture.path)).unwrap()
    }

    #[test]
    fn explicit_host_selection_gives_safe_summary_and_single_recheck() {
        let fixture = Fixture::new("PRIVATE-SELECTED-EXEC-A", b"inert-fixture-never-executed");
        let before = fixture.bytes();
        let mut session = HostBindingSession::new(MAIN);
        let offer = offer_for(&mut session, &fixture);
        let summary = &offer.summary;
        assert_eq!(summary.format, ModelFormat::Gguf);
        assert!(summary.declared);
        assert_eq!(summary.support, BindingSupport::Unknown);
        assert!(summary.trust_external);
        assert!(!summary.loadable && !summary.registered && !summary.authorized && !summary.executed && !summary.started);
        assert_eq!(summary.description_sha256.len(), 64);
        assert_eq!(summary.selected_file_sha256.len(), 64);
        assert!(!summary.selected_file_identity.is_empty());
        assert_eq!(summary.selected_file_size, before.len() as u64);
        assert!(session.offer(&main_window()).is_some());
        assert_eq!(session.offer(&main_window()).unwrap().handle, offer.handle);
        assert_eq!(fixture.bytes(), before);

        let confirmed = session.confirm(&main_window(), offer.handle, DESC_A, ModelFormat::Gguf).unwrap();
        assert_eq!(confirmed, *summary);
        assert!(!confirmed.authorized && !confirmed.executed && !confirmed.started && !confirmed.loadable && !confirmed.registered);
        assert!(session.offer(&main_window()).is_none());
        assert_eq!(session.confirm(&main_window(), offer.handle, DESC_A, ModelFormat::Gguf).unwrap_err(), HostBindingError::NoPendingSelection);
        assert_eq!(fixture.bytes(), before);
    }

    #[test]
    fn unknown_capabilities_never_block_but_proven_no_does() {
        let fixture = Fixture::new("PRIVATE-SELECTED-EXEC-A", b"inert");
        let mut session = HostBindingSession::new(MAIN);
        let unknown = Capabilities::unknown();
        for observed in [None, Some(&unknown)] {
            let ticket = session.begin_selection(&main_window(), DESC_A, ModelFormat::Gguf, observed).unwrap();
            let offer = session.complete_selection(&main_window(), ticket, Some(&fixture.path)).unwrap();
            assert_eq!(offer.summary.support, BindingSupport::Unknown);
            assert!(!offer.summary.support.blocks());
            let confirmed = session.confirm(&main_window(), offer.handle, DESC_A, ModelFormat::Gguf).unwrap();
            assert_eq!(confirmed.support, BindingSupport::Unknown);
        }
        let mut no = Capabilities::unknown();
        no.model_formats = FormatSupport::Known { formats: vec![ModelFormat::BasaltPack] };
        assert_eq!(
            session.begin_selection(&main_window(), DESC_A, ModelFormat::Gguf, Some(&no)).unwrap_err(),
            HostBindingError::Binding(BindingError::UnsupportedFormat)
        );
        assert!(session.offer(&main_window()).is_none());
        // Unknown-unlisted declaration is still non-blocking.
        let ticket = session.begin_selection(&main_window(), DESC_A, ModelFormat::BasaltPack, Some(&unknown)).unwrap();
        let offer = session.complete_selection(&main_window(), ticket, Some(&fixture.path)).unwrap();
        assert!(!offer.summary.declared);
        assert_eq!(offer.summary.support, BindingSupport::Unknown);
        assert!(session.confirm(&main_window(), offer.handle, DESC_A, ModelFormat::BasaltPack).is_ok());
    }

    #[test]
    fn wrong_window_invalidates_choosing_and_planned_state() {
        let fixture = Fixture::new("PRIVATE-SELECTED-EXEC-A", b"inert");
        let mut session = HostBindingSession::new(MAIN);
        let ticket = session.begin_selection(&main_window(), DESC_A, ModelFormat::Gguf, None).unwrap();
        assert_eq!(session.complete_selection(&other_window(), ticket, Some(&fixture.path)).unwrap_err(), HostBindingError::WrongWindow);
        assert_eq!(session.complete_selection(&main_window(), ticket, Some(&fixture.path)).unwrap_err(), HostBindingError::StaleSelection);

        let offer = offer_for(&mut session, &fixture);
        assert_eq!(session.offer(&other_window()), None);
        assert_eq!(session.confirm(&main_window(), offer.handle, DESC_A, ModelFormat::Gguf).unwrap_err(), HostBindingError::NoPendingSelection);

        let offer = offer_for(&mut session, &fixture);
        assert_eq!(session.confirm(&other_window(), offer.handle, DESC_A, ModelFormat::Gguf).unwrap_err(), HostBindingError::WrongWindow);
        assert_eq!(session.confirm(&main_window(), offer.handle, DESC_A, ModelFormat::Gguf).unwrap_err(), HostBindingError::NoPendingSelection);

        let ticket = session.begin_selection(&main_window(), DESC_A, ModelFormat::Gguf, None).unwrap();
        assert_eq!(session.cancel(&other_window()).unwrap_err(), HostBindingError::WrongWindow);
        assert_eq!(session.complete_selection(&main_window(), ticket, Some(&fixture.path)).unwrap_err(), HostBindingError::StaleSelection);
        assert_eq!(session.begin_selection(&other_window(), DESC_A, ModelFormat::Gguf, None).unwrap_err(), HostBindingError::WrongWindow);

        // Same label reopened with newer generations: old tickets/handles/callbacks must fail
        // without disturbing the newer incarnation's state, and an older generation can never
        // roll the session back or clear a newer plan.
        let w1 = main_window();
        let w2 = reopened_main();
        let w3 = third_main();
        let old_ticket = session.begin_selection(&w1, DESC_A, ModelFormat::Gguf, None).unwrap();
        let old_offer = session.complete_selection(&w1, old_ticket, Some(&fixture.path)).unwrap();
        // The first call from a reopened same-label generation clears the old plan and is stale.
        assert_eq!(
            session.complete_selection(&w2, old_ticket, Some(&fixture.path)).unwrap_err(),
            HostBindingError::StaleWindow,
            "a reopened generation invalidates the old plan and ticket"
        );
        assert_eq!(
            session.confirm(&w1, old_offer.handle, DESC_A, ModelFormat::Gguf).unwrap_err(),
            HostBindingError::StaleWindow
        );
        assert_eq!(session.cancel(&w1).unwrap_err(), HostBindingError::StaleWindow);
        assert!(session.offer(&w2).is_none());
        let ticket_w2 = session.begin_selection(&w2, DESC_A, ModelFormat::Gguf, None).unwrap();
        let offer_w2 = session.complete_selection(&w2, ticket_w2, Some(&fixture.path)).unwrap();
        assert_eq!(
            session.confirm(&w1, offer_w2.handle, DESC_A, ModelFormat::Gguf).unwrap_err(),
            HostBindingError::StaleWindow
        );
        assert_eq!(session.offer(&w1), None);
        assert_eq!(session.offer(&w2).unwrap().handle, offer_w2.handle, "old generation read/cancel must not clear the newer plan");
        assert_eq!(session.cancel(&w1).unwrap_err(), HostBindingError::StaleWindow);
        assert!(session.offer(&w2).is_some(), "old generation cancel must not clear the newer plan");
        let new_ticket = session.begin_selection(&w3, DESC_A, ModelFormat::Gguf, None).unwrap();
        assert_eq!(
            session.confirm(&w2, offer_w2.handle, DESC_A, ModelFormat::Gguf).unwrap_err(),
            HostBindingError::StaleWindow,
            "reopen with a newer generation revokes the old plan handle"
        );
        assert_eq!(
            session.complete_selection(&w2, ticket_w2, Some(&fixture.path)).unwrap_err(),
            HostBindingError::StaleWindow,
            "old generation completion cannot revive its old ticket"
        );
        assert_eq!(session.offer(&w1), None);
        assert_eq!(session.offer(&w2), None);
        let offer_w3 = session.complete_selection(&w3, new_ticket, Some(&fixture.path)).unwrap();
        assert_eq!(session.offer(&w3).unwrap().handle, offer_w3.handle);
        assert!(session.confirm(&w3, offer_w3.handle, DESC_A, ModelFormat::Gguf).is_ok());
        assert_eq!(fixture.bytes(), b"inert");
    }

    #[test]
    fn edit_format_cancel_reselect_and_late_callbacks_cannot_reuse_plans() {
        let fixture = Fixture::new("PRIVATE-SELECTED-EXEC-A", b"inert");
        let mut session = HostBindingSession::new(MAIN);

        // Cancel while choosing; late completion must not create a plan or open the path.
        let ticket1 = session.begin_selection(&main_window(), DESC_A, ModelFormat::Gguf, None).unwrap();
        session.invalidate(&main_window()).unwrap();
        assert_eq!(session.complete_selection(&main_window(), ticket1, Some(&fixture.path)).unwrap_err(), HostBindingError::StaleSelection);
        assert!(session.offer(&main_window()).is_none());

        // Reselect supersedes an older plan; late old confirmation must not disturb the newer plan.
        let ticket2 = session.begin_selection(&main_window(), DESC_A, ModelFormat::Gguf, None).unwrap();
        let offer2 = session.complete_selection(&main_window(), ticket2, Some(&fixture.path)).unwrap();
        let ticket3 = session.begin_selection(&main_window(), DESC_A, ModelFormat::Gguf, None).unwrap();
        let offer3 = session.complete_selection(&main_window(), ticket3, Some(&fixture.path)).unwrap();
        assert_ne!(offer2.handle, offer3.handle);
        assert_eq!(session.confirm(&main_window(), offer2.handle, DESC_A, ModelFormat::Gguf).unwrap_err(), HostBindingError::StaleSelection);
        assert!(session.offer(&main_window()).is_some(), "a late old handle must not consume the newer plan");
        assert!(session.confirm(&main_window(), offer3.handle, DESC_A, ModelFormat::Gguf).is_ok());

        // Editing or changing format invalidates the pending plan explicitly.
        for (variant, expected) in [
            (DESC_B, HostBindingError::Binding(BindingError::DescriptionChanged)),
            (DESC_A, HostBindingError::Binding(BindingError::FormatChanged)),
        ] {
            let offer = offer_for(&mut session, &fixture);
            let format = if matches!(expected, HostBindingError::Binding(BindingError::FormatChanged)) {
                ModelFormat::BasaltPack
            } else {
                ModelFormat::Gguf
            };
            assert_eq!(session.confirm(&main_window(), offer.handle, variant, format).unwrap_err(), expected);
            assert!(session.offer(&main_window()).is_none());
            assert_eq!(session.confirm(&main_window(), offer.handle, DESC_A, ModelFormat::Gguf).unwrap_err(), HostBindingError::NoPendingSelection);
        }

        // Picker cancelled by user: explicit cancel outcome; late completion cannot reuse its ticket.
        let ticket4 = session.begin_selection(&main_window(), DESC_A, ModelFormat::Gguf, None).unwrap();
        assert_eq!(session.complete_selection(&main_window(), ticket4, None).unwrap_err(), HostBindingError::Cancelled);
        assert_eq!(session.complete_selection(&main_window(), ticket4, Some(&fixture.path)).unwrap_err(), HostBindingError::StaleSelection);
        assert!(session.offer(&main_window()).is_none());

        // Explicit cancel of a plan; late confirm cannot reuse it.
        let offer = offer_for(&mut session, &fixture);
        session.cancel(&main_window()).unwrap();
        assert_eq!(session.confirm(&main_window(), offer.handle, DESC_A, ModelFormat::Gguf).unwrap_err(), HostBindingError::NoPendingSelection);
        assert_eq!(session.complete_selection(&main_window(), ticket4, Some(&fixture.path)).unwrap_err(), HostBindingError::StaleSelection);
        assert_eq!(fixture.bytes(), b"inert");
    }

    #[test]
    fn file_change_during_recheck_requires_reselect_and_consumes_plan() {
        let fixture = Fixture::new("PRIVATE-SELECTED-EXEC-A", b"inert-one");
        let mut session = HostBindingSession::new(MAIN);
        let offer = offer_for(&mut session, &fixture);
        fs::write(&fixture.path, b"inert-two").unwrap();
        let error = session.confirm(&main_window(), offer.handle, DESC_A, ModelFormat::Gguf).unwrap_err();
        assert_eq!(error, HostBindingError::Binding(BindingError::FileChanged));
        assert!(error.requires_reselect());
        assert!(session.offer(&main_window()).is_none());
        assert_eq!(session.confirm(&main_window(), offer.handle, DESC_A, ModelFormat::Gguf).unwrap_err(), HostBindingError::NoPendingSelection);
        // A fresh explicit selection after the change works.
        let fresh = offer_for(&mut session, &fixture);
        assert!(session.confirm(&main_window(), fresh.handle, DESC_A, ModelFormat::Gguf).is_ok());
    }

    #[test]
    fn debug_summaries_errors_and_offer_never_leak_paths_or_description() {
        let fixture = Fixture::new("PRIVATE-SELECTED-EXEC-A", b"inert");
        let mut session = HostBindingSession::new(MAIN);
        let offer = offer_for(&mut session, &fixture);
        let forbidden = [
            fixture.path.to_string_lossy().into_owned(),
            "PRIVATE-SELECTED-EXEC".to_string(),
            "PRIVATE-REL-EXEC".to_string(),
            "bin/".to_string(),
            "same-name".to_string(),
            "--model".to_string(),
            "{model}".to_string(),
            "--port".to_string(),
            "{port}".to_string(),
        ];
        for text in [
            format!("{session:?}"),
            format!("{offer:?}"),
            format!("{:?}", offer.summary),
            format!("{}", offer.handle.get()),
            format!("{}", SelectionTicket(1).get()),
        ] {
            assert!(!text.to_lowercase().contains("private"), "debug leaked: {text}");
            for raw in &forbidden {
                assert!(!text.contains(raw), "debug leaked {raw}: {text}");
            }
        }
        let confirmed = session.confirm(&main_window(), offer.handle, DESC_A, ModelFormat::Gguf).unwrap();
        for text in [format!("{:?}", confirmed), format!("{}", confirmed.selected_file_identity)] {
            assert!(!text.to_lowercase().contains("private"), "confirmed leaked: {text}");
            for raw in &forbidden {
                assert!(!text.contains(raw), "confirmed leaked {raw}: {text}");
            }
        }
        let errors = [
            HostBindingError::WrongWindow,
            HostBindingError::StaleWindow,
            HostBindingError::StaleSelection,
            HostBindingError::NoPendingSelection,
            HostBindingError::Cancelled,
            HostBindingError::Binding(BindingError::InvalidDescription),
            HostBindingError::Binding(BindingError::InvalidSelection),
            HostBindingError::Binding(BindingError::UnreadableSelection),
            HostBindingError::Binding(BindingError::UnsupportedFormat),
            HostBindingError::Binding(BindingError::Cancelled),
            HostBindingError::Binding(BindingError::Consumed),
            HostBindingError::Binding(BindingError::ConfirmationMismatch),
            HostBindingError::Binding(BindingError::DescriptionChanged),
            HostBindingError::Binding(BindingError::FormatChanged),
            HostBindingError::Binding(BindingError::FileChanged),
        ];
        for error in errors {
            let text = format!("{error} | {error:?}");
            assert!(!text.to_lowercase().contains("private"), "error leaked: {text}");
            for raw in &forbidden {
                assert!(!text.contains(raw), "error leaked {raw}: {text}");
            }
        }
    }

    #[test]
    fn trailing_unknown_support_reason_is_not_exposed_and_fixture_is_untouched() {
        let fixture = Fixture::new("PRIVATE-SELECTED-EXEC-A", b"inert-fixture");
        let mut unknown = Capabilities::unknown();
        unknown.model_formats = FormatSupport::Unknown {
            why: "PRIVATE-CAPABILITY-DIAGNOSTIC".into(),
        };
        // A Support::Unknown state is represented by the redacted enum and never blocks.
        let description = Description::import(DESC_A).unwrap();
        assert!(matches!(description.preview(ModelFormat::Gguf, Some(&unknown)).support, Support::Unknown { .. }));
        let mut session = HostBindingSession::new(MAIN);
        let ticket = session.begin_selection(&main_window(), DESC_A, ModelFormat::Gguf, Some(&unknown)).unwrap();
        let offer = session.complete_selection(&main_window(), ticket, Some(&fixture.path)).unwrap();
        let text = format!("{session:?} {offer:?} {:?}", offer.summary);
        assert!(!text.to_lowercase().contains("private"));
        assert_eq!(offer.summary.support, BindingSupport::Unknown);
        assert_eq!(fixture.bytes(), b"inert-fixture");
    }
}
