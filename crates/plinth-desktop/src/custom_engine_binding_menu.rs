//! Native host-menu entries for read-only local custom-engine binding checks and temporary
//! this-window session registration.
//!
//! The entries live only in the native tray/host menu; they never ask the frontend for a path,
//! never emit an event, and never add an IPC command, permission, persistence, authorization,
//! execution or launch path. The existing read-only check path and its default behavior stay
//! unchanged: it opens two native file pickers parented to the real main window, reads the
//! chosen PEC description with a 16 KiB + 1 strict UTF-8 bound, uses `HostBindingSession` for
//! the read-only binding check and one explicit recheck, and shows only a redacted safe summary
//! with a native Cancel/confirm dialog.
//!
//! The separate registration menu items reach the same pickers and summary via a distinct
//! explicit native consent dialog that states the registration is temporary for this window,
//! is cleared when the window closes, and does not authorize execution or launch. Only that
//! explicit consent registers the confirmed binding in memory; decline, cancel, close, errors
//! and stale callbacks register nothing. An explicit native revoke item clears it again,
//! even while another native dialog flow is busy, and CloseRequested clears the same instance
//! even when the tray policy hides instead of destroying the window. Both invalidate in-flight
//! attempts by epoch and advance the revocation watermark, while a fresh confirmation after
//! revoke/close/reopen can register normally.
//!
//! The pure lifecycle/flow core below is compiled by the isolated synthetic-fixture tests.
//! The `desktop` module (Tauri 2 native menu/dialog hooks) is excluded from `cfg(test)` so unit
//! tests do not need Tauri; the real desktop build compiles and checks it in future CI/builds.
//! Only the main webview is accepted; each webview creation gets a fresh monotonic generation
//! and the owner token is compared by Arc identity on window destruction, so a late result from
//! an old same-label window can never attach to or mutate the new window. Modal dialogs run on a
//! blocking worker without holding the registry or session lock.
//! `WindowSession` holds the read-only binding session together with the in-memory session
//! registration holder for each main-window incarnation; retiring that incarnation clears both
//! and advances the registration revocation watermark. Read-only confirmation still never stages
//! or registers anything.

use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use plinth_engines::contract::custom_binding::BindingSupport;
use plinth_engines::contract::custom_binding_host::{
    ConfirmedHostBinding, HostBindingError, HostBindingOffer, HostBindingSession,
    HostBindingSummary, HostWindow, PlanHandle, SelectionTicket,
};
use plinth_engines::contract::custom_binding_registration::{
    RegistrationConsent, SessionBindingRegistration, SessionRegistrationError,
    SessionRegistrationSummary,
};
use plinth_engines::contract::ModelFormat;
use plinth_runtime::cache_guard::open_local_cache_content;

const MAX_PEC_BYTES: usize = 16 * 1024;

const MENU_ID_PREFIX: &str = "custom-engine-binding:";
pub(crate) const MENU_ID_GGUF: &str = "custom-engine-binding:gguf";
pub(crate) const MENU_ID_STRATA_PACK: &str = "custom-engine-binding:strata_pack";
pub(crate) const MENU_ID_BASALT_PACK: &str = "custom-engine-binding:basalt_pack";
pub(crate) const MENU_ID_SHERPA_ONNX: &str = "custom-engine-binding:sherpa_onnx";
pub(crate) const SUBMENU_ID: &str = "custom-engine-binding-menu";

pub(crate) fn format_from_menu_id(id: &str) -> Option<ModelFormat> {
    if !id.starts_with(MENU_ID_PREFIX) {
        return None;
    }
    match id {
        MENU_ID_GGUF => Some(ModelFormat::Gguf),
        MENU_ID_STRATA_PACK => Some(ModelFormat::StrataPack),
        MENU_ID_BASALT_PACK => Some(ModelFormat::BasaltPack),
        MENU_ID_SHERPA_ONNX => Some(ModelFormat::SherpaOnnx),
        _ => None,
    }
}

pub(crate) fn menu_id_for(format: ModelFormat) -> &'static str {
    match format {
        ModelFormat::Gguf => MENU_ID_GGUF,
        ModelFormat::StrataPack => MENU_ID_STRATA_PACK,
        ModelFormat::BasaltPack => MENU_ID_BASALT_PACK,
        ModelFormat::SherpaOnnx => MENU_ID_SHERPA_ONNX,
    }
}

const REGISTRATION_ID_PREFIX: &str = "custom-engine-registration:";
pub(crate) const REGISTRATION_ID_GGUF: &str = "custom-engine-registration:gguf";
pub(crate) const REGISTRATION_ID_STRATA_PACK: &str = "custom-engine-registration:strata_pack";
pub(crate) const REGISTRATION_ID_BASALT_PACK: &str = "custom-engine-registration:basalt_pack";
pub(crate) const REGISTRATION_ID_SHERPA_ONNX: &str = "custom-engine-registration:sherpa_onnx";
pub(crate) const REGISTRATION_REVOKE_ID: &str = "custom-engine-registration:revoke";

pub(crate) fn registration_format_from_menu_id(id: &str) -> Option<ModelFormat> {
    if !id.starts_with(REGISTRATION_ID_PREFIX) {
        return None;
    }
    match id {
        REGISTRATION_ID_GGUF => Some(ModelFormat::Gguf),
        REGISTRATION_ID_STRATA_PACK => Some(ModelFormat::StrataPack),
        REGISTRATION_ID_BASALT_PACK => Some(ModelFormat::BasaltPack),
        REGISTRATION_ID_SHERPA_ONNX => Some(ModelFormat::SherpaOnnx),
        _ => None,
    }
}

pub(crate) fn registration_menu_id_for(format: ModelFormat) -> &'static str {
    match format {
        ModelFormat::Gguf => REGISTRATION_ID_GGUF,
        ModelFormat::StrataPack => REGISTRATION_ID_STRATA_PACK,
        ModelFormat::BasaltPack => REGISTRATION_ID_BASALT_PACK,
        ModelFormat::SherpaOnnx => REGISTRATION_ID_SHERPA_ONNX,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuAction {
    ReadOnly(ModelFormat),
    Register(ModelFormat),
    Revoke,
}

fn menu_action_from_id(id: &str) -> Option<MenuAction> {
    if let Some(format) = format_from_menu_id(id) {
        return Some(MenuAction::ReadOnly(format));
    }
    if let Some(format) = registration_format_from_menu_id(id) {
        return Some(MenuAction::Register(format));
    }
    (id == REGISTRATION_REVOKE_ID).then_some(MenuAction::Revoke)
}

pub(crate) fn handles_menu_id(id: &str) -> bool {
    menu_action_from_id(id).is_some()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuDispatch {
    RevokeImmediate,
    IgnoredBusy,
    RunBlocking,
}

fn menu_dispatch(action: MenuAction, busy: bool) -> MenuDispatch {
    match action {
        MenuAction::Revoke => MenuDispatch::RevokeImmediate,
        _ if busy => MenuDispatch::IgnoredBusy,
        _ => MenuDispatch::RunBlocking,
    }
}

/// Fixed host-flow errors. No variant carries a path, filename, window label, description or
/// argument, so dialogs/debug output cannot echo them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostFlowError {
    WindowUnavailable,
    PecRead,
    PecTooLarge,
    PecInvalid,
    UnsupportedFormat,
    Binding,
    AlreadyRegistered,
    RegistrationWindowUnavailable,
    RegistrationFailed,
}

impl HostFlowError {
    /// Fixed i18n catalog key for this error. The English/Chinese text is static.
    pub(crate) fn message_key(self) -> &'static str {
        match self {
            Self::WindowUnavailable => "host_binding.error_window",
            Self::PecRead => "host_binding.error_pec_read",
            Self::PecTooLarge => "host_binding.error_pec_too_large",
            Self::PecInvalid => "host_binding.error_pec_invalid",
            Self::UnsupportedFormat => "host_binding.error_unsupported",
            Self::Binding => "host_binding.error_binding",
            Self::AlreadyRegistered => "host_binding.error_already_registered",
            Self::RegistrationWindowUnavailable => "host_binding.error_registration_window",
            Self::RegistrationFailed => "host_binding.error_registration",
        }
    }
}

fn map_host_error(error: HostBindingError) -> HostFlowError {
    match error {
        HostBindingError::WrongWindow | HostBindingError::StaleWindow => {
            HostFlowError::WindowUnavailable
        }
        HostBindingError::Binding(
            plinth_engines::contract::custom_binding::BindingError::InvalidDescription,
        ) => HostFlowError::PecInvalid,
        HostBindingError::Binding(
            plinth_engines::contract::custom_binding::BindingError::UnsupportedFormat,
        ) => HostFlowError::UnsupportedFormat,
        HostBindingError::Binding(_)
        | HostBindingError::StaleSelection
        | HostBindingError::NoPendingSelection
        | HostBindingError::Cancelled => HostFlowError::Binding,
    }
}

fn map_registration_error(error: SessionRegistrationError) -> HostFlowError {
    match error {
        SessionRegistrationError::WrongWindow
        | SessionRegistrationError::StaleWindow
        | SessionRegistrationError::WindowDestroyed
        | SessionRegistrationError::ExpiredConfirmation => {
            HostFlowError::RegistrationWindowUnavailable
        }
        SessionRegistrationError::AlreadyRegistered => HostFlowError::AlreadyRegistered,
        SessionRegistrationError::StaleOffer
        | SessionRegistrationError::NoPendingRegistration
        | SessionRegistrationError::ConsentRequired
        | SessionRegistrationError::WrongSession => HostFlowError::RegistrationFailed,
    }
}

/// Read the explicitly host-selected PEC description directly, bounded to 16 KiB + 1 bytes and
/// strict UTF-8, through the existing local-file safety guard. No path is returned in errors.
fn read_selected_pec(path: &Path) -> Result<String, HostFlowError> {
    let file = open_local_cache_content(path).ok_or(HostFlowError::PecRead)?;
    let mut bytes = Vec::new();
    file.take((MAX_PEC_BYTES as u64) + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| HostFlowError::PecRead)?;
    if bytes.len() > MAX_PEC_BYTES {
        return Err(HostFlowError::PecTooLarge);
    }
    String::from_utf8(bytes).map_err(|_| HostFlowError::PecInvalid)
}

/// Host-side deterministic flow steps used by the native menu worker and by synthetic tests.
/// None of these functions opens a dialog or writes a file.
fn begin_from_pec(
    session: &mut HostBindingSession,
    window: &HostWindow,
    format: ModelFormat,
    pec_path: &Path,
) -> Result<SelectionTicket, HostFlowError> {
    let pec = read_selected_pec(pec_path)?;
    session
        .begin_selection(window, &pec, format, None)
        .map_err(map_host_error)
}

fn complete_from_executable(
    session: &mut HostBindingSession,
    window: &HostWindow,
    ticket: SelectionTicket,
    executable_path: &Path,
) -> Result<HostBindingOffer, HostFlowError> {
    session
        .complete_selection(window, ticket, Some(executable_path))
        .map_err(map_host_error)
}

fn confirm_binding_from_pec(
    session: &mut HostBindingSession,
    window: &HostWindow,
    handle: PlanHandle,
    format: ModelFormat,
    pec_path: &Path,
) -> Result<ConfirmedHostBinding, HostFlowError> {
    // Re-read the selected PEC file at the single confirmation so a changed description is
    // detected and requires reselection instead of using the original text. A failed reread is
    // still a confirmation attempt and must consume/release this window generation's pending
    // plan; `invalidate` is generation-aware so an old callback cannot clear newer window state.
    let pec = match read_selected_pec(pec_path) {
        Ok(pec) => pec,
        Err(error) => {
            let _ = session.invalidate(window);
            return Err(error);
        }
    };
    session
        .confirm_binding(window, handle, &pec, format)
        .map_err(map_host_error)
}

fn confirm_from_pec(
    session: &mut HostBindingSession,
    window: &HostWindow,
    handle: PlanHandle,
    format: ModelFormat,
    pec_path: &Path,
) -> Result<HostBindingSummary, HostFlowError> {
    confirm_binding_from_pec(session, window, handle, format, pec_path)
        .map(|confirmed| confirmed.summary().clone())
}

fn register_confirmed_binding(
    registration: &mut SessionBindingRegistration,
    window: &HostWindow,
    confirmed: ConfirmedHostBinding,
) -> Result<SessionRegistrationSummary, HostFlowError> {
    let offer = registration
        .prepare(confirmed)
        .map_err(map_registration_error)?;
    match registration.register(window, offer, RegistrationConsent::Explicit) {
        Ok(summary) => Ok(summary),
        Err(error) => {
            let _ = registration.cancel(window, offer);
            Err(map_registration_error(error))
        }
    }
}

fn confirm_and_maybe_register(
    host: &mut HostBindingSession,
    registration: &mut SessionBindingRegistration,
    window: &HostWindow,
    handle: PlanHandle,
    format: ModelFormat,
    pec_path: &Path,
    explicit_consent: bool,
) -> Result<Option<SessionRegistrationSummary>, HostFlowError> {
    if !explicit_consent {
        let _ = host.invalidate(window);
        return Ok(None);
    }
    let confirmed = confirm_binding_from_pec(host, window, handle, format, pec_path)?;
    match register_confirmed_binding(registration, window, confirmed) {
        Ok(summary) => Ok(Some(summary)),
        Err(error) => {
            let _ = host.invalidate(window);
            Err(error)
        }
    }
}

fn revoke_window_registration(
    registration: &mut SessionBindingRegistration,
    window: &HostWindow,
) -> Result<(), HostFlowError> {
    registration.revoke(window).map_err(map_registration_error)
}

/// A generation/identity token for one window incarnation. Clones share the Arc.
#[derive(Clone)]
pub(crate) struct OwnerToken {
    generation: u64,
    alive: Arc<AtomicBool>,
}

impl OwnerToken {
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    fn same(&self, other: &Self) -> bool {
        self.generation == other.generation && Arc::ptr_eq(&self.alive, &other.alive)
    }
}

/// Pure host-window lifecycle core. Every open/reopen of the main webview increments the
/// generation and invalidates the previous token; closing an old token by Arc identity can never
/// clear a replacement. No locks are held by callers while modal dialogs run.
pub(crate) struct LifecycleCore<T> {
    next_generation: u64,
    current: Option<(OwnerToken, Arc<T>)>,
}

impl<T> LifecycleCore<T> {
    pub(crate) fn new() -> Self {
        Self {
            next_generation: 0,
            current: None,
        }
    }

    pub(crate) fn open<F>(&mut self, make: F) -> (OwnerToken, Arc<T>, Option<Arc<T>>)
    where
        F: FnOnce(OwnerToken) -> T,
    {
        let replaced = self.current.take().map(|(old_token, old_owner)| {
            old_token.alive.store(false, Ordering::Release);
            old_owner
        });
        self.next_generation = self.next_generation.saturating_add(1);
        let token = OwnerToken {
            generation: self.next_generation,
            alive: Arc::new(AtomicBool::new(true)),
        };
        let owner = Arc::new(make(token.clone()));
        self.current = Some((token.clone(), owner.clone()));
        (token, owner, replaced)
    }

    pub(crate) fn close(&mut self, token: &OwnerToken) -> Option<Arc<T>> {
        token.alive.store(false, Ordering::Release);
        if self
            .current
            .as_ref()
            .is_some_and(|(current, _)| current.same(token))
        {
            self.current.take().map(|(_, owner)| owner)
        } else {
            None
        }
    }

    pub(crate) fn is_current(&self, token: &OwnerToken) -> bool {
        token.is_alive()
            && self
                .current
                .as_ref()
                .is_some_and(|(current, _)| current.same(token))
    }

    pub(crate) fn current(&self) -> Option<(OwnerToken, Arc<T>)> {
        self.current
            .as_ref()
            .filter(|(token, _)| token.is_alive())
            .map(|(token, owner)| (token.clone(), owner.clone()))
    }
}

/// Per-window-incarnation host state: the existing read-only binding session and the
/// in-memory registration holder used by the separate explicit registration entry. Both are
/// created for the exact main-window generation and are torn down together when that window
/// incarnation is destroyed or replaced. The existing read-only confirmation flow never stages
/// or registers anything.
pub(crate) struct WindowSession {
    generation: u64,
    epoch: u64,
    pub(crate) host: HostBindingSession,
    pub(crate) registration: SessionBindingRegistration,
}

impl WindowSession {
    pub(crate) fn new(generation: u64) -> Self {
        Self {
            generation,
            epoch: 0,
            host: HostBindingSession::new("main"),
            registration: SessionBindingRegistration::new("main"),
        }
    }

    pub(crate) fn host_window(&self) -> HostWindow {
        HostWindow::new("main", self.generation)
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }

    fn bump_epoch(&mut self) {
        self.epoch = self.epoch.saturating_add(1);
    }

    fn cancel_host_attempt(&mut self) {
        let window = self.host_window();
        let _ = self.host.cancel(&window);
    }

    /// Explicit revoke or user-visible close request: invalidate all in-flight menu attempts,
    /// cancel any pending picker plan, clear the in-memory registration and advance its
    /// revocation watermark. The live window generation remains usable for a fresh,
    /// separately confirmed registration after reopen. This is memory-only cleanup.
    pub(crate) fn revoke_current(&mut self) -> Result<(), HostFlowError> {
        self.bump_epoch();
        self.cancel_host_attempt();
        let window = self.host_window();
        revoke_window_registration(&mut self.registration, &window)
    }

    /// CloseRequested may hide to the tray instead of destroying the window; clear the same
    /// way as an explicit revoke so the consent promise holds while keeping the window's
    /// generation alive for a fresh confirmation after reopen.
    pub(crate) fn close_requested(&mut self) -> Result<(), HostFlowError> {
        self.revoke_current()
    }

    /// Host window destroyed/replaced: invalidate in-flight attempts, cancel any pending
    /// read-only selection/plan and clear any staged/registered binding for this incarnation,
    /// advancing the revocation watermark so older confirmations and offers cannot be reused.
    pub(crate) fn retire(&mut self) {
        self.bump_epoch();
        self.cancel_host_attempt();
        let window = self.host_window();
        let _ = self.registration.destroy(&window);
    }

    pub(crate) fn invalidate_attempt(&mut self, epoch: u64) {
        if self.epoch == epoch {
            let window = self.host_window();
            let _ = self.host.invalidate(&window);
        }
    }

    pub(crate) fn begin_attempt(
        &mut self,
        epoch: u64,
        format: ModelFormat,
        pec_path: &Path,
    ) -> Result<SelectionTicket, HostFlowError> {
        if self.epoch != epoch {
            return Err(HostFlowError::WindowUnavailable);
        }
        let window = self.host_window();
        begin_from_pec(&mut self.host, &window, format, pec_path)
    }

    pub(crate) fn complete_attempt(
        &mut self,
        epoch: u64,
        ticket: SelectionTicket,
        executable_path: &Path,
    ) -> Result<HostBindingOffer, HostFlowError> {
        if self.epoch != epoch {
            return Err(HostFlowError::WindowUnavailable);
        }
        let window = self.host_window();
        complete_from_executable(&mut self.host, &window, ticket, executable_path)
    }

    pub(crate) fn confirm_attempt(
        &mut self,
        epoch: u64,
        handle: PlanHandle,
        format: ModelFormat,
        pec_path: &Path,
    ) -> Result<HostBindingSummary, HostFlowError> {
        if self.epoch != epoch {
            return Err(HostFlowError::WindowUnavailable);
        }
        let window = self.host_window();
        confirm_from_pec(&mut self.host, &window, handle, format, pec_path)
    }

    pub(crate) fn registered_attempt(
        &mut self,
        epoch: u64,
    ) -> Result<Option<SessionRegistrationSummary>, HostFlowError> {
        if self.epoch != epoch {
            return Err(HostFlowError::WindowUnavailable);
        }
        let window = self.host_window();
        self.registration
            .registered(&window)
            .map_err(map_registration_error)
    }

    pub(crate) fn confirm_and_register_attempt(
        &mut self,
        epoch: u64,
        handle: PlanHandle,
        format: ModelFormat,
        pec_path: &Path,
        explicit_consent: bool,
    ) -> Result<Option<SessionRegistrationSummary>, HostFlowError> {
        if self.epoch != epoch {
            return Err(HostFlowError::WindowUnavailable);
        }
        let window = self.host_window();
        confirm_and_maybe_register(
            &mut self.host,
            &mut self.registration,
            &window,
            handle,
            format,
            pec_path,
            explicit_consent,
        )
    }
}

#[cfg(not(test))]
mod desktop {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use tauri::menu::{IsMenuItem, MenuItem, Submenu};
    use tauri::plugin::{Builder as PluginBuilder, TauriPlugin};
    use tauri::{AppHandle, Manager, Runtime, Window, WindowEvent};
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

    struct HostOwner<R: Runtime> {
        window: Window<R>,
        session: Mutex<WindowSession>,
        busy: AtomicBool,
    }

    struct HostRegistry<R: Runtime> {
        lifecycle: Mutex<LifecycleCore<HostOwner<R>>>,
    }

    impl<R: Runtime> HostRegistry<R> {
        fn new() -> Self {
            Self {
                lifecycle: Mutex::new(LifecycleCore::new()),
            }
        }

        fn attach(
            &self,
            window: Window<R>,
        ) -> (OwnerToken, Arc<HostOwner<R>>, Option<Arc<HostOwner<R>>>) {
            let mut core = lock(&self.lifecycle);
            core.open(|token| HostOwner {
                window,
                session: Mutex::new(WindowSession::new(token.generation())),
                busy: AtomicBool::new(false),
            })
        }

        fn retire(&self, old: Arc<HostOwner<R>>) {
            let mut session = lock(&old.session);
            session.retire();
        }

        fn detach(&self, token: &OwnerToken) {
            let removed = lock(&self.lifecycle).close(token);
            if let Some(old) = removed {
                self.retire(old);
            }
        }

        fn close_requested(&self, token: &OwnerToken) {
            let owner = {
                let core = lock(&self.lifecycle);
                if core.is_current(token) {
                    core.current().map(|(_, owner)| owner)
                } else {
                    None
                }
            };
            if let Some(owner) = owner {
                let mut state = lock(&owner.session);
                let _ = state.close_requested();
            }
        }

        fn is_current(&self, token: &OwnerToken) -> bool {
            lock(&self.lifecycle).is_current(token)
        }

        fn current(&self) -> Option<(OwnerToken, Arc<HostOwner<R>>)> {
            lock(&self.lifecycle).current()
        }
    }

    fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        mutex
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    struct BusyGuard<R: Runtime>(Arc<HostOwner<R>>);

    impl<R: Runtime> Drop for BusyGuard<R> {
        fn drop(&mut self) {
            self.0.busy.store(false, Ordering::Release);
        }
    }

    fn with_state<R: Runtime, T>(
        owner: &HostOwner<R>,
        action: impl FnOnce(&mut WindowSession) -> T,
    ) -> T {
        let mut state = lock(&owner.session);
        action(&mut state)
    }

    fn attempt_current<R: Runtime>(
        registry: &HostRegistry<R>,
        owner: &HostOwner<R>,
        token: &OwnerToken,
        epoch: u64,
    ) -> bool {
        registry.is_current(token) && with_state(owner, |state| state.epoch() == epoch)
    }

    fn invalidate_attempt<R: Runtime>(owner: &HostOwner<R>, epoch: u64) {
        let mut state = lock(&owner.session);
        state.invalidate_attempt(epoch);
    }

    fn show_error_if_attempt<R: Runtime>(
        registry: &HostRegistry<R>,
        owner: &HostOwner<R>,
        token: &OwnerToken,
        epoch: u64,
        window: &Window<R>,
        error: HostFlowError,
    ) {
        if attempt_current(registry, owner, token, epoch) {
            show_error(registry, token, window, error);
        }
    }

    fn format_label(format: ModelFormat) -> String {
        let key = match format {
            ModelFormat::Gguf => "engines.custom_preview_format_gguf",
            ModelFormat::StrataPack => "engines.custom_preview_format_strata_pack",
            ModelFormat::BasaltPack => "engines.custom_preview_format_basalt_pack",
            ModelFormat::SherpaOnnx => "engines.custom_preview_format_sherpa_onnx",
        };
        crate::i18n::tr(key, &[])
    }

    fn summary_fields_text(
        format: ModelFormat,
        declared: bool,
        support: BindingSupport,
        description_sha256: &str,
        selected_file_sha256: &str,
        selected_file_size: u64,
    ) -> String {
        let declared_key = if declared {
            "engines.custom_preview_declared_yes"
        } else {
            "engines.custom_preview_declared_no"
        };
        let support_key = match support {
            BindingSupport::Yes => "engines.custom_preview_support_other",
            BindingSupport::No => "engines.custom_preview_support_other",
            BindingSupport::Unknown => "engines.custom_preview_support_unknown",
        };
        let file_line = crate::i18n::tr(
            "host_binding.summary_file",
            &[
                ("size", serde_json::json!(selected_file_size)),
                ("hash", serde_json::json!(selected_file_sha256)),
            ],
        );
        let description_line = crate::i18n::tr(
            "host_binding.summary_description",
            &[("hash", serde_json::json!(description_sha256))],
        );
        [
            format!(
                "{}: {}",
                crate::i18n::tr("engines.custom_preview_result_format", &[]),
                format_label(format)
            ),
            format!(
                "{}: {}",
                crate::i18n::tr("engines.custom_preview_declared", &[]),
                crate::i18n::tr(declared_key, &[])
            ),
            format!(
                "{}: {}",
                crate::i18n::tr("engines.custom_preview_support", &[]),
                crate::i18n::tr(support_key, &[])
            ),
            file_line,
            description_line,
        ]
        .join("\n")
    }

    fn summary_fields_body(summary: &HostBindingSummary) -> String {
        summary_fields_text(
            summary.format,
            summary.declared,
            summary.support,
            &summary.description_sha256,
            &summary.selected_file_sha256,
            summary.selected_file_size,
        )
    }

    fn summary_body(summary: &HostBindingSummary) -> String {
        format!(
            "{}\n{}",
            summary_fields_body(summary),
            crate::i18n::tr("host_binding.summary_note", &[])
        )
    }

    fn registration_consent_body(summary: &HostBindingSummary) -> String {
        format!(
            "{}\n\n{}",
            summary_fields_body(summary),
            crate::i18n::tr("host_binding.register_consent_note", &[])
        )
    }

    fn registration_done_body(summary: &SessionRegistrationSummary) -> String {
        format!(
            "{}\n\n{}",
            summary_fields_text(
                summary.format,
                summary.declared,
                summary.support,
                &summary.description_sha256,
                &summary.selected_file_sha256,
                summary.selected_file_size,
            ),
            crate::i18n::tr("host_binding.register_done_note", &[])
        )
    }

    fn confirmed_summary_body(summary: &HostBindingSummary) -> String {
        format!(
            "{}\n{}",
            summary_body(summary),
            crate::i18n::tr("host_binding.confirmed_note", &[])
        )
    }

    fn pick_file<R: Runtime>(
        window: &Window<R>,
        title: String,
        filter: Option<(&str, &[&str])>,
    ) -> Option<PathBuf> {
        let mut builder = window.dialog().file().set_title(title).set_parent(window);
        if let Some((name, extensions)) = filter {
            builder = builder.add_filter(name.to_string(), extensions);
        }
        builder.blocking_pick_file()?.into_path().ok()
    }

    fn ask_confirm<R: Runtime>(
        window: &Window<R>,
        title: &str,
        body: &str,
        confirm_label: &str,
        cancel_label: &str,
    ) -> bool {
        window
            .dialog()
            .message(body.to_string())
            .title(title.to_string())
            .kind(MessageDialogKind::Info)
            .parent(window)
            .buttons(MessageDialogButtons::OkCancelCustom(
                confirm_label.to_string(),
                cancel_label.to_string(),
            ))
            .blocking_show()
    }

    fn show_info<R: Runtime>(
        window: &Window<R>,
        title: &str,
        body: &str,
        close_label: &str,
        error: bool,
    ) {
        let kind = if error {
            MessageDialogKind::Error
        } else {
            MessageDialogKind::Info
        };
        let _ = window
            .dialog()
            .message(body.to_string())
            .title(title.to_string())
            .kind(kind)
            .parent(window)
            .buttons(MessageDialogButtons::OkCustom(close_label.to_string()))
            .blocking_show();
    }

    fn show_error<R: Runtime>(
        registry: &HostRegistry<R>,
        token: &OwnerToken,
        window: &Window<R>,
        error: HostFlowError,
    ) {
        if !registry.is_current(token) {
            return;
        }
        show_info(
            window,
            &crate::i18n::tr("host_binding.error_title", &[]),
            &crate::i18n::tr(error.message_key(), &[]),
            &crate::i18n::tr("host_binding.close", &[]),
            true,
        );
    }

    fn run_flow<R: Runtime>(
        registry: Arc<HostRegistry<R>>,
        token: OwnerToken,
        owner: Arc<HostOwner<R>>,
        format: ModelFormat,
        epoch: u64,
    ) {
        if !attempt_current(&registry, &owner, &token, epoch) {
            return;
        }
        let window = owner.window.clone();
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();

        let pec_filter = crate::i18n::tr("engines.custom_preview_description_label", &[]);
        let Some(pec_path) = pick_file(
            &window,
            crate::i18n::tr("host_binding.pick_pec_title", &[]),
            Some((pec_filter.as_str(), &["json"])),
        ) else {
            return;
        };
        if !attempt_current(&registry, &owner, &token, epoch) {
            return;
        }
        let ticket = match with_state(&owner, |state| {
            state.begin_attempt(epoch, format, &pec_path)
        }) {
            Ok(ticket) => ticket,
            Err(error) => {
                show_error_if_attempt(&registry, &owner, &token, epoch, &window, error);
                return;
            }
        };
        if !attempt_current(&registry, &owner, &token, epoch) {
            return;
        }
        let Some(executable_path) = pick_file(
            &window,
            crate::i18n::tr("host_binding.pick_executable_title", &[]),
            None,
        ) else {
            invalidate_attempt(&owner, epoch);
            return;
        };
        if !attempt_current(&registry, &owner, &token, epoch) {
            return;
        }
        let offer = match with_state(&owner, |state| {
            state.complete_attempt(epoch, ticket, &executable_path)
        }) {
            Ok(offer) => offer,
            Err(error) => {
                show_error_if_attempt(&registry, &owner, &token, epoch, &window, error);
                return;
            }
        };
        if !attempt_current(&registry, &owner, &token, epoch) {
            return;
        }
        let confirmed = ask_confirm(
            &window,
            &crate::i18n::tr("host_binding.summary_title", &[]),
            &summary_body(&offer.summary),
            &crate::i18n::tr("host_binding.confirm", &[]),
            &crate::i18n::tr("common.cancel", &[]),
        );
        if !attempt_current(&registry, &owner, &token, epoch) {
            return;
        }
        if !confirmed {
            invalidate_attempt(&owner, epoch);
            return;
        }
        let confirmed_summary = match with_state(&owner, |state| {
            state.confirm_attempt(epoch, offer.handle, format, &pec_path)
        }) {
            Ok(summary) => summary,
            Err(error) => {
                if attempt_current(&registry, &owner, &token, epoch) {
                    invalidate_attempt(&owner, epoch);
                    show_error(&registry, &token, &window, error);
                }
                return;
            }
        };
        if !attempt_current(&registry, &owner, &token, epoch) {
            return;
        }
        show_info(
            &window,
            &crate::i18n::tr("host_binding.confirmed_title", &[]),
            &confirmed_summary_body(&confirmed_summary),
            &crate::i18n::tr("host_binding.close", &[]),
            false,
        );
    }

    fn run_registration_flow<R: Runtime>(
        registry: Arc<HostRegistry<R>>,
        token: OwnerToken,
        owner: Arc<HostOwner<R>>,
        format: ModelFormat,
        epoch: u64,
    ) {
        if !attempt_current(&registry, &owner, &token, epoch) {
            return;
        }
        let window = owner.window.clone();
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();

        let existing = with_state(&owner, |state| state.registered_attempt(epoch));
        if !attempt_current(&registry, &owner, &token, epoch) {
            return;
        }
        match existing {
            Ok(Some(_)) => {
                show_error(
                    &registry,
                    &token,
                    &window,
                    HostFlowError::AlreadyRegistered,
                );
                return;
            }
            Ok(None) => {}
            Err(error) => {
                show_error_if_attempt(&registry, &owner, &token, epoch, &window, error);
                return;
            }
        }

        let pec_filter = crate::i18n::tr("engines.custom_preview_description_label", &[]);
        let Some(pec_path) = pick_file(
            &window,
            crate::i18n::tr("host_binding.pick_pec_title", &[]),
            Some((pec_filter.as_str(), &["json"])),
        ) else {
            return;
        };
        if !attempt_current(&registry, &owner, &token, epoch) {
            return;
        }
        let ticket = match with_state(&owner, |state| {
            state.begin_attempt(epoch, format, &pec_path)
        }) {
            Ok(ticket) => ticket,
            Err(error) => {
                show_error_if_attempt(&registry, &owner, &token, epoch, &window, error);
                return;
            }
        };
        if !attempt_current(&registry, &owner, &token, epoch) {
            return;
        }
        let Some(executable_path) = pick_file(
            &window,
            crate::i18n::tr("host_binding.pick_executable_title", &[]),
            None,
        ) else {
            invalidate_attempt(&owner, epoch);
            return;
        };
        if !attempt_current(&registry, &owner, &token, epoch) {
            return;
        }
        let offer = match with_state(&owner, |state| {
            state.complete_attempt(epoch, ticket, &executable_path)
        }) {
            Ok(offer) => offer,
            Err(error) => {
                show_error_if_attempt(&registry, &owner, &token, epoch, &window, error);
                return;
            }
        };
        if !attempt_current(&registry, &owner, &token, epoch) {
            return;
        }
        let consent = ask_confirm(
            &window,
            &crate::i18n::tr("host_binding.register_consent_title", &[]),
            &registration_consent_body(&offer.summary),
            &crate::i18n::tr("host_binding.register_confirm", &[]),
            &crate::i18n::tr("host_binding.register_decline", &[]),
        );
        if !attempt_current(&registry, &owner, &token, epoch) {
            return;
        }
        let result = with_state(&owner, |state| {
            state.confirm_and_register_attempt(
                epoch,
                offer.handle,
                format,
                &pec_path,
                consent,
            )
        });
        if !attempt_current(&registry, &owner, &token, epoch) {
            return;
        }
        match result {
            Ok(Some(summary)) => {
                show_info(
                    &window,
                    &crate::i18n::tr("host_binding.register_done_title", &[]),
                    &registration_done_body(&summary),
                    &crate::i18n::tr("host_binding.close", &[]),
                    false,
                );
            }
            Ok(None) => {}
            Err(error) => show_error_if_attempt(
                &registry,
                &owner,
                &token,
                epoch,
                &window,
                error,
            ),
        }
    }

    fn finish_revoke_flow<R: Runtime>(
        registry: Arc<HostRegistry<R>>,
        token: OwnerToken,
        owner: Arc<HostOwner<R>>,
        epoch: u64,
        result: Result<(), HostFlowError>,
    ) {
        if !attempt_current(&registry, &owner, &token, epoch) {
            return;
        }
        let window = owner.window.clone();
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        if !attempt_current(&registry, &owner, &token, epoch) {
            return;
        }
        match result {
            Ok(()) => show_info(
                &window,
                &crate::i18n::tr("host_binding.revoke_title", &[]),
                &crate::i18n::tr("host_binding.revoke_note", &[]),
                &crate::i18n::tr("host_binding.close", &[]),
                false,
            ),
            Err(error) => show_error(&registry, &token, &window, error),
        }
    }

    pub(crate) fn plugin<R: Runtime>() -> TauriPlugin<R> {
        let registry = Arc::new(HostRegistry::<R>::new());
        let setup_registry = registry.clone();
        let ready_registry = registry.clone();
        PluginBuilder::<R>::new("custom-engine-binding-menu")
            .setup(move |app, _| {
                let _ = app.manage(setup_registry.clone());
                Ok(())
            })
            .on_webview_ready(move |view| {
                if view.label() != "main" {
                    return;
                }
                let window = view.window();
                let (token, _owner, replaced) = ready_registry.attach(window.clone());
                if let Some(old) = replaced {
                    ready_registry.retire(old);
                }
                let event_registry = ready_registry.clone();
                window.on_window_event(move |event| match event {
                    WindowEvent::CloseRequested { .. } => event_registry.close_requested(&token),
                    WindowEvent::Destroyed => event_registry.detach(&token),
                    _ => {}
                });
            })
            .build()
    }

    pub(crate) fn tray_submenu<R: Runtime, M: Manager<R>>(app: &M) -> tauri::Result<Submenu<R>> {
        fn item<R: Runtime, M: Manager<R>>(
            app: &M,
            format: ModelFormat,
        ) -> tauri::Result<MenuItem<R>> {
            MenuItem::with_id(
                app,
                menu_id_for(format),
                format_label(format),
                true,
                None::<&str>,
            )
        }
        fn registration_item<R: Runtime, M: Manager<R>>(
            app: &M,
            format: ModelFormat,
        ) -> tauri::Result<MenuItem<R>> {
            let label = crate::i18n::tr(
                "host_binding.register_menu_label",
                &[("format", serde_json::json!(format_label(format)))],
            );
            MenuItem::with_id(
                app,
                registration_menu_id_for(format),
                label,
                true,
                None::<&str>,
            )
        }
        let gguf = item(app, ModelFormat::Gguf)?;
        let strata = item(app, ModelFormat::StrataPack)?;
        let basalt = item(app, ModelFormat::BasaltPack)?;
        let sherpa = item(app, ModelFormat::SherpaOnnx)?;
        let reg_gguf = registration_item(app, ModelFormat::Gguf)?;
        let reg_strata = registration_item(app, ModelFormat::StrataPack)?;
        let reg_basalt = registration_item(app, ModelFormat::BasaltPack)?;
        let reg_sherpa = registration_item(app, ModelFormat::SherpaOnnx)?;
        let revoke = MenuItem::with_id(
            app,
            REGISTRATION_REVOKE_ID,
            crate::i18n::tr("host_binding.register_revoke_menu", &[]),
            true,
            None::<&str>,
        )?;
        let items: [&dyn IsMenuItem<R>; 9] = [
            &gguf,
            &strata,
            &basalt,
            &sherpa,
            &reg_gguf,
            &reg_strata,
            &reg_basalt,
            &reg_sherpa,
            &revoke,
        ];
        Submenu::with_id_and_items(
            app,
            SUBMENU_ID,
            crate::i18n::tr("tray.custom_engine_bind", &[]),
            true,
            &items,
        )
    }

    pub(crate) fn start_from_menu<R: Runtime>(app: &AppHandle<R>, menu_id: &str) {
        let Some(action) = menu_action_from_id(menu_id) else {
            return;
        };
        let Some(state) = app.try_state::<Arc<HostRegistry<R>>>() else {
            return;
        };
        let registry = state.inner().clone();
        let Some((token, owner)) = registry.current() else {
            return;
        };
        let busy = owner.busy.load(Ordering::Acquire);
        match menu_dispatch(action, busy) {
            MenuDispatch::IgnoredBusy => {}
            MenuDispatch::RevokeImmediate => {
                // Explicit withdrawal is independent of the blocking-dialog BusyGuard:
                // clear the current window instance synchronously before any feedback UI.
                if !registry.is_current(&token) {
                    return;
                }
                let result = with_state(&owner, |state| state.revoke_current());
                if !registry.is_current(&token) {
                    return;
                }
                if busy {
                    return;
                }
                if owner
                    .busy
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    return;
                }
                let epoch = with_state(&owner, |state| state.epoch());
                let guard = BusyGuard(owner.clone());
                tauri::async_runtime::spawn_blocking(move || {
                    let _guard = guard;
                    finish_revoke_flow(registry, token, owner, epoch, result);
                });
            }
            MenuDispatch::RunBlocking => {
                let epoch = with_state(&owner, |state| state.epoch());
                if owner
                    .busy
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    return;
                }
                let guard = BusyGuard(owner.clone());
                tauri::async_runtime::spawn_blocking(move || {
                    let _guard = guard;
                    match action {
                        MenuAction::ReadOnly(format) => {
                            run_flow(registry, token, owner, format, epoch)
                        }
                        MenuAction::Register(format) => {
                            run_registration_flow(registry, token, owner, format, epoch)
                        }
                        MenuAction::Revoke => {}
                    }
                });
            }
        }
    }
}

#[cfg(not(test))]
pub(crate) use desktop::{plugin, start_from_menu, tray_submenu};

#[cfg(test)]
mod tests {
    use super::*;

    const PEC: &str = r#"{"schema":1,"contract":"plinth.engine/v1","engine_id":"host-menu-fixture","executable":"bin/PRIVATE-REL-EXEC","args":["--model","{model}","--port","{port}"],"formats":["gguf"]}"#;

    struct Fixture {
        _dir: tempfile::TempDir,
        pec: std::path::PathBuf,
        exe: std::path::PathBuf,
    }

    impl Fixture {
        fn new(pec: &str, exe: &[u8]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let pec_path = dir.path().join("PRIVATE-PEC-DESC.json");
            let exe_path = dir.path().join("PRIVATE-EXECUTABLE");
            std::fs::write(&pec_path, pec).unwrap();
            std::fs::write(&exe_path, exe).unwrap();
            Self {
                _dir: dir,
                pec: pec_path,
                exe: exe_path,
            }
        }

        fn exe_bytes(&self) -> Vec<u8> {
            std::fs::read(&self.exe).unwrap()
        }
    }

    fn host_window() -> HostWindow {
        HostWindow::new("main", 1)
    }

    fn pick_offer(
        host: &mut HostBindingSession,
        window: &HostWindow,
        fixture: &Fixture,
    ) -> HostBindingOffer {
        let ticket = begin_from_pec(host, window, ModelFormat::Gguf, &fixture.pec).unwrap();
        complete_from_executable(host, window, ticket, &fixture.exe).unwrap()
    }

    fn confirmation(
        host: &mut HostBindingSession,
        window: &HostWindow,
        fixture: &Fixture,
    ) -> ConfirmedHostBinding {
        let offer = pick_offer(host, window, fixture);
        host.confirm_binding(window, offer.handle, PEC, ModelFormat::Gguf)
            .unwrap()
    }

    fn current_registration(state: &mut WindowSession) -> Option<SessionRegistrationSummary> {
        let epoch = state.epoch();
        state.registered_attempt(epoch).unwrap()
    }

    #[test]
    fn lifecycle_core_tracks_generation_and_same_label_reopen() {
        let mut core: LifecycleCore<u64> = LifecycleCore::new();
        let (t1, o1, old) = core.open(|token| token.generation() * 10);
        assert!(old.is_none());
        assert_eq!(t1.generation(), 1);
        assert_eq!(*o1, 10u64);
        assert!(core.is_current(&t1));
        assert!(core.current().is_some());

        let (t2, o2, old) = core.open(|token| token.generation() * 10);
        assert_eq!(t2.generation(), 2);
        assert_eq!(*o2, 20u64);
        assert_eq!(old.as_ref().map(|o| **o), Some(10u64));
        assert!(!t1.is_alive());
        assert!(!core.is_current(&t1));
        assert!(core.is_current(&t2));
        // A late Destroyed callback for the old same-label incarnation cannot clear the new one.
        assert!(core.close(&t1).is_none());
        assert!(core.is_current(&t2));
        assert_eq!(core.current().unwrap().0.generation(), 2);
        // Closing the current token retires exactly it and increments on the next open.
        assert_eq!(core.close(&t2).map(|o| *o), Some(20u64));
        assert!(!core.is_current(&t2));
        let (t3, o3, old) = core.open(|token| token.generation() * 10);
        assert_eq!(t3.generation(), 3);
        assert_eq!(*o3, 30u64);
        assert!(old.is_none());
        assert!(!core.is_current(&t1) && core.is_current(&t3));
    }

    #[test]
    fn window_session_read_only_confirmation_never_registers_and_retire_clears_pending() {
        let fixture = Fixture::new(PEC, b"inert-executable");
        let mut state = WindowSession::new(1);
        let window = state.host_window();
        let ticket =
            begin_from_pec(&mut state.host, &window, ModelFormat::Gguf, &fixture.pec).unwrap();
        let offer =
            complete_from_executable(&mut state.host, &window, ticket, &fixture.exe).unwrap();
        let confirmed = confirm_from_pec(
            &mut state.host,
            &window,
            offer.handle,
            ModelFormat::Gguf,
            &fixture.pec,
        )
        .unwrap();
        assert_eq!(confirmed, offer.summary);
        assert!(!confirmed.registered);
        assert_eq!(
            state.registration.registered(&window).unwrap(),
            None,
            "read-only confirmation must not stage or register a session binding"
        );
        assert!(state.host.offer(&window).is_none());

        // A pending read-only plan is cleared when the window incarnation is retired.
        let ticket =
            begin_from_pec(&mut state.host, &window, ModelFormat::Gguf, &fixture.pec).unwrap();
        let _offer =
            complete_from_executable(&mut state.host, &window, ticket, &fixture.exe).unwrap();
        assert!(state.host.offer(&window).is_some());
        state.retire();
        assert!(state.host.offer(&window).is_none());
        assert_eq!(
            state.registration.registered(&window),
            Err(SessionRegistrationError::WindowDestroyed)
        );
    }

    #[test]
    fn window_session_destroy_clears_active_registration_and_expires_old_confirmations() {
        let fixture = Fixture::new(PEC, b"inert-executable");
        let mut state = WindowSession::new(1);
        let window = state.host_window();
        let confirmed = confirmation(&mut state.host, &window, &fixture);
        let staged = state.registration.prepare(confirmed).unwrap();
        let registered = state
            .registration
            .register(&window, staged, RegistrationConsent::Explicit)
            .unwrap();
        assert!(registered.registered);
        assert!(registered.trust_external);
        assert!(!registered.persistent);
        assert!(!registered.authorized);
        assert!(!registered.executed);
        assert!(!registered.started);
        assert!(!registered.loadable);

        let pre_destroy = confirmation(&mut state.host, &window, &fixture);
        state.retire();
        assert_eq!(
            state.registration.registered(&window),
            Err(SessionRegistrationError::WindowDestroyed)
        );
        assert_eq!(
            state.registration.prepare(pre_destroy),
            Err(SessionRegistrationError::ExpiredConfirmation)
        );
        assert_eq!(
            state
                .registration
                .register(&window, staged, RegistrationConsent::Explicit),
            Err(SessionRegistrationError::WindowDestroyed)
        );
        assert_eq!(
            state.registration.cancel(&window, staged),
            Err(SessionRegistrationError::WindowDestroyed)
        );
        state.retire();
    }

    #[test]
    fn same_label_reopen_fresh_window_session_and_late_callbacks_are_isolated() {
        let fixture = Fixture::new(PEC, b"inert-executable");
        let mut core: LifecycleCore<std::sync::Mutex<WindowSession>> = LifecycleCore::new();
        let (token1, owner1, replaced) = core.open(|token| {
            std::sync::Mutex::new(WindowSession::new(token.generation()))
        });
        assert!(replaced.is_none());
        let old_window;
        let old_offer;
        let old_confirmation;
        {
            let mut state = owner1.lock().unwrap();
            old_window = state.host_window();
            assert_eq!(old_window.generation(), 1);
            let old_confirm = confirmation(&mut state.host, &old_window, &fixture);
            old_confirmation = confirmation(&mut state.host, &old_window, &fixture);
            old_offer = state.registration.prepare(old_confirm).unwrap();
            assert_eq!(state.registration.registered(&old_window).unwrap(), None);
        }

        // The replacement same-label webview attaches before an old Destroyed callback;
        // the registry retires the replaced owner exactly as HostRegistry::attach does.
        let (token2, owner2, replaced) = core.open(|token| {
            std::sync::Mutex::new(WindowSession::new(token.generation()))
        });
        let old = replaced.expect("same-label reopen returns the replaced owner");
        old.lock().unwrap().retire();
        assert!(!core.is_current(&token1));
        assert!(core.is_current(&token2));
        assert!(core.close(&token1).is_none());
        assert!(core.is_current(&token2));

        {
            let mut old_state = owner1.lock().unwrap();
            assert_eq!(
                old_state.registration.registered(&old_window),
                Err(SessionRegistrationError::WindowDestroyed)
            );
            assert_eq!(
                old_state.registration.register(
                    &old_window,
                    old_offer,
                    RegistrationConsent::Explicit
                ),
                Err(SessionRegistrationError::WindowDestroyed)
            );
            assert_eq!(
                old_state.registration.cancel(&old_window, old_offer),
                Err(SessionRegistrationError::WindowDestroyed)
            );
            assert_eq!(
                old_state.registration.prepare(old_confirmation),
                Err(SessionRegistrationError::ExpiredConfirmation)
            );
            old_state.retire();
        }

        let new_window;
        {
            let mut state = owner2.lock().unwrap();
            new_window = state.host_window();
            assert_eq!(new_window.generation(), 2);
            assert_eq!(state.registration.registered(&new_window).unwrap(), None);
            let fresh = confirmation(&mut state.host, &new_window, &fixture);
            let staged = state.registration.prepare(fresh).unwrap();
            assert_eq!(
                state.registration.register(
                    &new_window,
                    old_offer,
                    RegistrationConsent::Explicit
                ),
                Err(SessionRegistrationError::WrongSession)
            );
            assert_eq!(
                state.registration.cancel(&new_window, old_offer),
                Err(SessionRegistrationError::WrongSession)
            );
            assert_eq!(
                state.registration.revoke(&old_window),
                Err(SessionRegistrationError::StaleWindow)
            );
            let registered = state
                .registration
                .register(&new_window, staged, RegistrationConsent::Explicit)
                .unwrap();
            assert!(registered.registered);
        }

        // Late old-generation callbacks after the new window has registered cannot reach it.
        {
            let mut old_state = owner1.lock().unwrap();
            assert_eq!(
                old_state.registration.register(
                    &old_window,
                    old_offer,
                    RegistrationConsent::Explicit
                ),
                Err(SessionRegistrationError::WindowDestroyed)
            );
            assert_eq!(
                old_state.registration.cancel(&old_window, old_offer),
                Err(SessionRegistrationError::WindowDestroyed)
            );
            assert_eq!(
                old_state.registration.revoke(&old_window),
                Err(SessionRegistrationError::WindowDestroyed)
            );
            assert_eq!(old_state.registration.destroy(&old_window), Ok(()));
        }
        let still_registered = owner2
            .lock()
            .unwrap()
            .registration
            .registered(&new_window)
            .unwrap()
            .expect("new generation keeps its registration");
        assert!(still_registered.registered);

        let closed = core.close(&token2).expect("current window owner closes");
        {
            let mut closed_state = closed.lock().unwrap();
            closed_state.retire();
            assert_eq!(
                closed_state.registration.registered(&new_window),
                Err(SessionRegistrationError::WindowDestroyed)
            );
        }
    }

    #[test]
    fn registration_flow_requires_explicit_consent_and_rejects_cancel_no_error() {
        let fixture = Fixture::new(PEC, b"inert-executable");
        let mut state = WindowSession::new(1);
        let window = state.host_window();

        let offer = pick_offer(&mut state.host, &window, &fixture);
        let declined = confirm_and_maybe_register(
            &mut state.host,
            &mut state.registration,
            &window,
            offer.handle,
            ModelFormat::Gguf,
            &fixture.pec,
            false,
        )
        .unwrap();
        assert_eq!(declined, None);
        assert_eq!(state.registration.registered(&window).unwrap(), None);
        assert!(state.host.offer(&window).is_none());

        let offer = pick_offer(&mut state.host, &window, &fixture);
        std::fs::write(
            &fixture.pec,
            PEC.replace("host-menu-fixture", "changed-host-fixture"),
        )
        .unwrap();
        assert_eq!(
            confirm_and_maybe_register(
                &mut state.host,
                &mut state.registration,
                &window,
                offer.handle,
                ModelFormat::Gguf,
                &fixture.pec,
                true,
            )
            .unwrap_err(),
            HostFlowError::Binding
        );
        assert_eq!(state.registration.registered(&window).unwrap(), None);
        assert!(state.host.offer(&window).is_none());

        std::fs::write(&fixture.pec, PEC).unwrap();
        let offer = pick_offer(&mut state.host, &window, &fixture);
        std::fs::remove_file(&fixture.pec).unwrap();
        assert_eq!(
            confirm_and_maybe_register(
                &mut state.host,
                &mut state.registration,
                &window,
                offer.handle,
                ModelFormat::Gguf,
                &fixture.pec,
                true,
            )
            .unwrap_err(),
            HostFlowError::PecRead
        );
        assert_eq!(state.registration.registered(&window).unwrap(), None);
        assert!(state.host.offer(&window).is_none());
        std::fs::write(&fixture.pec, PEC).unwrap();
    }

    #[test]
    fn registration_flow_explicit_consent_registers_and_explicit_revoke_clears() {
        let fixture = Fixture::new(PEC, b"inert-executable");
        let mut state = WindowSession::new(1);
        let window = state.host_window();

        let offer = pick_offer(&mut state.host, &window, &fixture);
        let first = confirm_and_maybe_register(
            &mut state.host,
            &mut state.registration,
            &window,
            offer.handle,
            ModelFormat::Gguf,
            &fixture.pec,
            true,
        )
        .unwrap()
        .expect("explicit consent must register");
        assert!(first.registered);
        assert!(first.trust_external);
        assert!(!first.persistent);
        assert!(!first.authorized);
        assert!(!first.executed);
        assert!(!first.started);
        assert!(!first.loadable);
        let debug = format!("{first:?}");
        for raw in [
            fixture.pec.to_string_lossy().as_ref(),
            fixture.exe.to_string_lossy().as_ref(),
            "PRIVATE",
            "host-menu-fixture",
            "--model",
        ] {
            assert!(!debug.contains(raw), "registration summary leaked {raw}");
        }
        assert_eq!(
            state.registration.registered(&window).unwrap(),
            Some(first.clone())
        );
        assert!(state.host.offer(&window).is_none());

        let offer = pick_offer(&mut state.host, &window, &fixture);
        assert_eq!(
            confirm_and_maybe_register(
                &mut state.host,
                &mut state.registration,
                &window,
                offer.handle,
                ModelFormat::Gguf,
                &fixture.pec,
                true,
            )
            .unwrap_err(),
            HostFlowError::AlreadyRegistered
        );
        assert_eq!(
            state.registration.registered(&window).unwrap(),
            Some(first)
        );
        assert!(state.host.offer(&window).is_none());

        let pre_revoke = confirmation(&mut state.host, &window, &fixture);
        assert_eq!(
            revoke_window_registration(&mut state.registration, &window),
            Ok(())
        );
        assert_eq!(state.registration.registered(&window).unwrap(), None);
        assert_eq!(
            state.registration.prepare(pre_revoke),
            Err(SessionRegistrationError::ExpiredConfirmation)
        );

        let offer = pick_offer(&mut state.host, &window, &fixture);
        let second = confirm_and_maybe_register(
            &mut state.host,
            &mut state.registration,
            &window,
            offer.handle,
            ModelFormat::Gguf,
            &fixture.pec,
            true,
        )
        .unwrap()
        .expect("fresh explicit registration after revoke");
        assert!(second.registered);
        assert_eq!(
            state.registration.registered(&window).unwrap(),
            Some(second)
        );
        assert_eq!(
            revoke_window_registration(&mut state.registration, &window),
            Ok(())
        );
        assert_eq!(state.registration.registered(&window).unwrap(), None);
    }

    #[test]
    fn registration_old_instance_callback_cannot_register_or_disturb_new_instance() {
        let fixture = Fixture::new(PEC, b"inert-executable");
        let mut core: LifecycleCore<std::sync::Mutex<WindowSession>> = LifecycleCore::new();
        let (old_token, old_owner, replaced) = core.open(|token| {
            std::sync::Mutex::new(WindowSession::new(token.generation()))
        });
        assert!(replaced.is_none());
        let old_window;
        let old_offer;
        let old_confirmed;
        {
            let mut state = old_owner.lock().unwrap();
            old_window = state.host_window();
            old_confirmed = confirmation(&mut state.host, &old_window, &fixture);
            old_offer = pick_offer(&mut state.host, &old_window, &fixture);
        }

        let (new_token, new_owner, replaced) = core.open(|token| {
            std::sync::Mutex::new(WindowSession::new(token.generation()))
        });
        let old = replaced.expect("same-label reopen returns old owner");
        old.lock().unwrap().retire();
        assert!(!core.is_current(&old_token));
        assert!(core.close(&old_token).is_none());
        assert!(core.is_current(&new_token));

        {
            let mut old_state = old_owner.lock().unwrap();
            assert_eq!(
                register_confirmed_binding(
                    &mut old_state.registration,
                    &old_window,
                    old_confirmed
                ),
                Err(HostFlowError::RegistrationWindowUnavailable)
            );
            assert_eq!(
                old_state.registration.registered(&old_window),
                Err(SessionRegistrationError::WindowDestroyed)
            );
            let WindowSession {
                host,
                registration,
                ..
            } = &mut *old_state;
            let late_offer = confirm_and_maybe_register(
                host,
                registration,
                &old_window,
                old_offer.handle,
                ModelFormat::Gguf,
                &fixture.pec,
                true,
            );
            assert!(matches!(late_offer, Err(HostFlowError::Binding)));
            assert_eq!(
                old_state.registration.registered(&old_window),
                Err(SessionRegistrationError::WindowDestroyed)
            );
            old_state.retire();
        }

        let new_window;
        let new_summary;
        {
            let mut state = new_owner.lock().unwrap();
            new_window = state.host_window();
            assert_eq!(new_window.generation(), 2);
            assert_eq!(state.registration.registered(&new_window).unwrap(), None);
            let offer = pick_offer(&mut state.host, &new_window, &fixture);
            let WindowSession {
                host,
                registration,
                ..
            } = &mut *state;
            new_summary = confirm_and_maybe_register(
                host,
                registration,
                &new_window,
                offer.handle,
                ModelFormat::Gguf,
                &fixture.pec,
                true,
            )
            .unwrap()
            .expect("new instance explicit registration");
            assert!(new_summary.registered);
        }

        {
            let mut old_state = old_owner.lock().unwrap();
            let _ = old_state.registration.revoke(&old_window);
            let _ = old_state.registration.destroy(&old_window);
            assert_eq!(
                old_state.registration.registered(&old_window),
                Err(SessionRegistrationError::WindowDestroyed)
            );
        }
        let current = new_owner
            .lock()
            .unwrap()
            .registration
            .registered(&new_window)
            .unwrap()
            .expect("new instance keeps its registration");
        assert_eq!(current, new_summary);
        assert_eq!(
            revoke_window_registration(
                &mut new_owner.lock().unwrap().registration,
                &new_window
            ),
            Ok(())
        );
        assert_eq!(
            new_owner
                .lock()
                .unwrap()
                .registration
                .registered(&new_window)
                .unwrap(),
            None
        );
    }

    #[test]
    fn revoke_invalidates_inflight_selection_and_allows_fresh_consent() {
        let fixture = Fixture::new(PEC, b"inert-executable");
        let mut state = WindowSession::new(1);
        let first_epoch = state.epoch();
        let ticket = state
            .begin_attempt(first_epoch, ModelFormat::Gguf, &fixture.pec)
            .unwrap();
        assert_eq!(state.revoke_current(), Ok(()));
        assert_ne!(state.epoch(), first_epoch);
        assert_eq!(
            state
                .complete_attempt(first_epoch, ticket, &fixture.exe)
                .unwrap_err(),
            HostFlowError::WindowUnavailable
        );
        assert_eq!(current_registration(&mut state), None);

        // Repeated explicit revoke while no dialog is tracked is safe and idempotent.
        assert_eq!(state.revoke_current(), Ok(()));
        assert_eq!(state.revoke_current(), Ok(()));
        assert_eq!(current_registration(&mut state), None);

        // A fresh selection and fresh explicit consent work after revoke.
        let fresh_epoch = state.epoch();
        let ticket = state
            .begin_attempt(fresh_epoch, ModelFormat::Gguf, &fixture.pec)
            .unwrap();
        let offer = state
            .complete_attempt(fresh_epoch, ticket, &fixture.exe)
            .unwrap();
        assert_eq!(
            state
                .confirm_and_register_attempt(
                    first_epoch,
                    offer.handle,
                    ModelFormat::Gguf,
                    &fixture.pec,
                    true,
                )
                .unwrap_err(),
            HostFlowError::WindowUnavailable
        );
        let registered = state
            .confirm_and_register_attempt(
                fresh_epoch,
                offer.handle,
                ModelFormat::Gguf,
                &fixture.pec,
                true,
            )
            .unwrap()
            .expect("fresh explicit registration after revoke");
        assert!(registered.registered);
        assert!(state.registered_attempt(fresh_epoch).unwrap().unwrap().registered);
    }

    #[test]
    fn revoke_invalidates_preissued_confirmation_and_late_register_callback() {
        let fixture = Fixture::new(PEC, b"inert-executable");
        let mut state = WindowSession::new(1);
        let window = state.host_window();
        let mut old_host = HostBindingSession::new("main");
        let pre_revoke = confirmation(&mut old_host, &window, &fixture);
        let old_epoch = state.epoch();
        let ticket = state
            .begin_attempt(old_epoch, ModelFormat::Gguf, &fixture.pec)
            .unwrap();
        let offer = state
            .complete_attempt(old_epoch, ticket, &fixture.exe)
            .unwrap();

        assert_eq!(state.revoke_current(), Ok(()));
        assert_eq!(
            register_confirmed_binding(&mut state.registration, &window, pre_revoke),
            Err(HostFlowError::RegistrationWindowUnavailable)
        );
        assert_eq!(current_registration(&mut state), None);
        assert_eq!(
            state
                .confirm_and_register_attempt(
                    old_epoch,
                    offer.handle,
                    ModelFormat::Gguf,
                    &fixture.pec,
                    true,
                )
                .unwrap_err(),
            HostFlowError::WindowUnavailable
        );
        assert_eq!(current_registration(&mut state), None);

        let fresh_epoch = state.epoch();
        let ticket = state
            .begin_attempt(fresh_epoch, ModelFormat::Gguf, &fixture.pec)
            .unwrap();
        let offer = state
            .complete_attempt(fresh_epoch, ticket, &fixture.exe)
            .unwrap();
        let fresh = state
            .confirm_and_register_attempt(
                fresh_epoch,
                offer.handle,
                ModelFormat::Gguf,
                &fixture.pec,
                true,
            )
            .unwrap()
            .expect("fresh confirmation after revoked old confirmation");
        assert!(fresh.registered);
    }

    #[test]
    fn close_requested_clears_active_selection_and_confirmation_and_allows_fresh_consent() {
        let fixture = Fixture::new(PEC, b"inert-executable");
        let mut state = WindowSession::new(1);
        let window = state.host_window();
        let epoch = state.epoch();
        let ticket = state
            .begin_attempt(epoch, ModelFormat::Gguf, &fixture.pec)
            .unwrap();
        let offer = state
            .complete_attempt(epoch, ticket, &fixture.exe)
            .unwrap();
        let first = state
            .confirm_and_register_attempt(
                epoch,
                offer.handle,
                ModelFormat::Gguf,
                &fixture.pec,
                true,
            )
            .unwrap()
            .expect("initial explicit registration");
        assert!(first.registered);

        let mut pre_close_host = HostBindingSession::new("main");
        let pre_close = confirmation(&mut pre_close_host, &window, &fixture);
        let close_epoch = state.epoch();
        let ticket = state
            .begin_attempt(close_epoch, ModelFormat::Gguf, &fixture.pec)
            .unwrap();
        let pending = state
            .complete_attempt(close_epoch, ticket, &fixture.exe)
            .unwrap();

        // CloseRequested may hide to tray instead of destroying the window; it must still
        // clear the registration and invalidate this in-flight attempt.
        assert_eq!(state.close_requested(), Ok(()));
        assert_ne!(state.epoch(), close_epoch);
        assert_eq!(state.host_window().generation(), 1);
        assert_eq!(current_registration(&mut state), None);
        assert_eq!(
            state.registered_attempt(close_epoch).unwrap_err(),
            HostFlowError::WindowUnavailable
        );
        assert_eq!(
            register_confirmed_binding(&mut state.registration, &window, pre_close),
            Err(HostFlowError::RegistrationWindowUnavailable)
        );
        assert_eq!(
            state
                .confirm_and_register_attempt(
                    close_epoch,
                    pending.handle,
                    ModelFormat::Gguf,
                    &fixture.pec,
                    true,
                )
                .unwrap_err(),
            HostFlowError::WindowUnavailable
        );
        assert_eq!(current_registration(&mut state), None);

        // Repeated close cleanup is safe and remains empty.
        assert_eq!(state.close_requested(), Ok(()));
        assert_eq!(current_registration(&mut state), None);

        // Fresh selection, confirmation and explicit consent work after the close/reopen.
        let fresh_epoch = state.epoch();
        let ticket = state
            .begin_attempt(fresh_epoch, ModelFormat::Gguf, &fixture.pec)
            .unwrap();
        let offer = state
            .complete_attempt(fresh_epoch, ticket, &fixture.exe)
            .unwrap();
        let fresh = state
            .confirm_and_register_attempt(
                fresh_epoch,
                offer.handle,
                ModelFormat::Gguf,
                &fixture.pec,
                true,
            )
            .unwrap()
            .expect("fresh explicit registration after close/reopen");
        assert!(fresh.registered);
    }

    #[test]
    fn close_requested_old_callbacks_do_not_pollute_new_generation() {
        let fixture = Fixture::new(PEC, b"inert-executable");
        let mut core: LifecycleCore<std::sync::Mutex<WindowSession>> = LifecycleCore::new();
        let (old_token, old_owner, replaced) = core.open(|token| {
            std::sync::Mutex::new(WindowSession::new(token.generation()))
        });
        assert!(replaced.is_none());
        let old_window;
        let old_epoch;
        let old_offer;
        let old_confirmed;
        {
            let mut state = old_owner.lock().unwrap();
            old_window = state.host_window();
            old_epoch = state.epoch();
            let mut host = HostBindingSession::new("main");
            old_confirmed = confirmation(&mut host, &old_window, &fixture);
            old_offer = pick_offer(&mut state.host, &old_window, &fixture);
            assert_eq!(state.close_requested(), Ok(()));
            assert_eq!(state.close_requested(), Ok(()));
            assert_eq!(current_registration(&mut state), None);
        }
        {
            let mut old_state = old_owner.lock().unwrap();
            assert_eq!(
                old_state
                    .confirm_and_register_attempt(
                        old_epoch,
                        old_offer.handle,
                        ModelFormat::Gguf,
                        &fixture.pec,
                        true,
                    )
                    .unwrap_err(),
                HostFlowError::WindowUnavailable
            );
            assert_eq!(
                register_confirmed_binding(&mut old_state.registration, &old_window, old_confirmed),
                Err(HostFlowError::RegistrationWindowUnavailable)
            );
            assert_eq!(current_registration(&mut old_state), None);
        }

        let (new_token, new_owner, replaced) = core.open(|token| {
            std::sync::Mutex::new(WindowSession::new(token.generation()))
        });
        let old = replaced.expect("same-label reopen returns old owner");
        old.lock().unwrap().retire();
        assert!(!core.is_current(&old_token));
        assert!(core.close(&old_token).is_none());
        assert!(core.is_current(&new_token));

        {
            let mut state = new_owner.lock().unwrap();
            let window = state.host_window();
            assert_eq!(window.generation(), 2);
            let epoch = state.epoch();
            let ticket = state
                .begin_attempt(epoch, ModelFormat::Gguf, &fixture.pec)
                .unwrap();
            let offer = state
                .complete_attempt(epoch, ticket, &fixture.exe)
                .unwrap();
            let fresh = state
                .confirm_and_register_attempt(
                    epoch,
                    offer.handle,
                    ModelFormat::Gguf,
                    &fixture.pec,
                    true,
                )
                .unwrap()
                .expect("fresh registration on reopened generation");
            assert!(fresh.registered);
        }
        // Late old cleanup cannot affect the newly registered generation.
        {
            let mut old_state = old_owner.lock().unwrap();
            let _ = old_state.revoke_current();
            let _ = old_state.close_requested();
        }
        {
            let mut state = new_owner.lock().unwrap();
            let epoch = state.epoch();
            assert!(state.registered_attempt(epoch).unwrap().unwrap().registered);
            assert_eq!(state.revoke_current(), Ok(()));
            assert_eq!(current_registration(&mut state), None);
        }
    }

    #[test]
    fn menu_dispatch_revoke_bypasses_busy_guard_while_blocking_actions_are_dropped() {
        assert_eq!(
            menu_dispatch(MenuAction::Revoke, true),
            MenuDispatch::RevokeImmediate
        );
        assert_eq!(
            menu_dispatch(MenuAction::Revoke, false),
            MenuDispatch::RevokeImmediate
        );
        assert_eq!(
            menu_dispatch(MenuAction::ReadOnly(ModelFormat::Gguf), true),
            MenuDispatch::IgnoredBusy
        );
        assert_eq!(
            menu_dispatch(MenuAction::Register(ModelFormat::Gguf), true),
            MenuDispatch::IgnoredBusy
        );
        assert_eq!(
            menu_dispatch(MenuAction::ReadOnly(ModelFormat::Gguf), false),
            MenuDispatch::RunBlocking
        );
        assert_eq!(
            menu_dispatch(MenuAction::Register(ModelFormat::Gguf), false),
            MenuDispatch::RunBlocking
        );
    }

    #[test]
    fn synthetic_host_flow_reads_selected_pec_and_rechecks_once_safely() {
        let fixture = Fixture::new(PEC, b"inert-executable-fixture");
        let before = fixture.exe_bytes();
        assert_eq!(read_selected_pec(&fixture.pec).unwrap(), PEC);
        let mut session = HostBindingSession::new("main");
        let window = host_window();
        let ticket =
            begin_from_pec(&mut session, &window, ModelFormat::Gguf, &fixture.pec).unwrap();
        let offer = complete_from_executable(&mut session, &window, ticket, &fixture.exe).unwrap();
        assert_eq!(offer.summary.format, ModelFormat::Gguf);
        assert!(offer.summary.declared);
        assert_eq!(offer.summary.support, BindingSupport::Unknown);
        assert!(offer.summary.trust_external);
        assert!(!offer.summary.loadable);
        assert!(!offer.summary.registered);
        assert!(!offer.summary.authorized);
        assert!(!offer.summary.executed);
        assert!(!offer.summary.started);
        assert_eq!(offer.summary.description_sha256.len(), 64);
        assert_eq!(offer.summary.selected_file_sha256.len(), 64);
        assert_eq!(offer.summary.selected_file_size, before.len() as u64);
        let debug = format!("{offer:?} {:?}", offer.summary);
        for raw in [
            fixture.pec.to_string_lossy().as_ref(),
            fixture.exe.to_string_lossy().as_ref(),
            "PRIVATE-PEC-DESC",
            "PRIVATE-EXECUTABLE",
            "PRIVATE-REL-EXEC",
            "host-menu-fixture",
            "--model",
            "{model}",
        ] {
            assert!(
                !debug.to_lowercase().contains("private"),
                "path/private leaked: {debug}"
            );
            assert!(!debug.contains(raw), "raw content leaked ({raw}): {debug}");
        }
        let confirmed = confirm_from_pec(
            &mut session,
            &window,
            offer.handle,
            ModelFormat::Gguf,
            &fixture.pec,
        )
        .unwrap();
        assert_eq!(confirmed, offer.summary);
        assert_eq!(fixture.exe_bytes(), before);
        assert_eq!(
            confirm_from_pec(
                &mut session,
                &window,
                offer.handle,
                ModelFormat::Gguf,
                &fixture.pec
            )
            .unwrap_err(),
            HostFlowError::Binding,
            "single confirmation cannot be reused"
        );
    }

    #[test]
    fn pec_reader_enforces_bounds_utf8_and_fixed_errors() {
        let fixture = Fixture::new(PEC, b"inert");
        let too_large = format!("{}{}", PEC, " ".repeat(MAX_PEC_BYTES + 1 - PEC.len()));
        assert_eq!(too_large.len(), MAX_PEC_BYTES + 1);
        std::fs::write(&fixture.pec, too_large).unwrap();
        assert_eq!(
            read_selected_pec(&fixture.pec),
            Err(HostFlowError::PecTooLarge)
        );
        std::fs::write(&fixture.pec, [0x7b, 0xff, 0xfe, 0x7d]).unwrap();
        assert_eq!(
            read_selected_pec(&fixture.pec),
            Err(HostFlowError::PecInvalid)
        );
        let missing = fixture._dir.path().join("PRIVATE-MISSING");
        assert_eq!(read_selected_pec(&missing), Err(HostFlowError::PecRead));
        assert_eq!(format_from_menu_id("other"), None);
        assert!(!HostFlowError::PecRead.message_key().contains("PRIVATE"));
        assert!(!HostFlowError::Binding.message_key().contains("PRIVATE"));
        let all = [
            HostFlowError::WindowUnavailable,
            HostFlowError::PecRead,
            HostFlowError::PecTooLarge,
            HostFlowError::PecInvalid,
            HostFlowError::UnsupportedFormat,
            HostFlowError::Binding,
            HostFlowError::AlreadyRegistered,
            HostFlowError::RegistrationWindowUnavailable,
            HostFlowError::RegistrationFailed,
        ];
        for error in all {
            let text = format!("{error:?} | {}", error.message_key());
            assert!(
                text.starts_with("host_binding.") || text.contains("host_binding."),
                "{text}"
            );
            assert!(!text.to_lowercase().contains("private"), "{text}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let target = fixture._dir.path().join("PRIVATE-TARGET.json");
            std::fs::write(&target, PEC).unwrap();
            let link = fixture._dir.path().join("PRIVATE-LINK.json");
            symlink(&target, &link).unwrap();
            assert_eq!(read_selected_pec(&link), Err(HostFlowError::PecRead));
        }
    }

    #[test]
    fn changed_pec_or_executable_and_cancel_require_reselect() {
        let fixture = Fixture::new(PEC, b"inert-one");
        let window = host_window();
        let mut session = HostBindingSession::new("main");
        let ticket =
            begin_from_pec(&mut session, &window, ModelFormat::Gguf, &fixture.pec).unwrap();
        let offer = complete_from_executable(&mut session, &window, ticket, &fixture.exe).unwrap();
        // Editing/replacing the selected PEC file before confirmation consumes the plan.
        std::fs::write(
            &fixture.pec,
            PEC.replace("host-menu-fixture", "changed-host-fixture"),
        )
        .unwrap();
        let error = confirm_from_pec(
            &mut session,
            &window,
            offer.handle,
            ModelFormat::Gguf,
            &fixture.pec,
        )
        .unwrap_err();
        assert_eq!(error, HostFlowError::Binding);
        assert_eq!(
            confirm_from_pec(
                &mut session,
                &window,
                offer.handle,
                ModelFormat::Gguf,
                &fixture.pec
            )
            .unwrap_err(),
            HostFlowError::Binding
        );
        // Fresh flow, executable changes before confirm: detected by the file recheck.
        std::fs::write(&fixture.pec, PEC).unwrap();
        let ticket =
            begin_from_pec(&mut session, &window, ModelFormat::Gguf, &fixture.pec).unwrap();
        let offer = complete_from_executable(&mut session, &window, ticket, &fixture.exe).unwrap();
        std::fs::write(&fixture.exe, b"inert-two").unwrap();
        assert_eq!(
            confirm_from_pec(
                &mut session,
                &window,
                offer.handle,
                ModelFormat::Gguf,
                &fixture.pec
            )
            .unwrap_err(),
            HostFlowError::Binding
        );
        // Cancel/invalidate drops a pending plan; a fresh explicit flow then succeeds.
        let ticket =
            begin_from_pec(&mut session, &window, ModelFormat::Gguf, &fixture.pec).unwrap();
        let offer = complete_from_executable(&mut session, &window, ticket, &fixture.exe).unwrap();
        session.invalidate(&window).unwrap();
        assert_eq!(
            confirm_from_pec(
                &mut session,
                &window,
                offer.handle,
                ModelFormat::Gguf,
                &fixture.pec
            )
            .unwrap_err(),
            HostFlowError::Binding
        );
        let ticket =
            begin_from_pec(&mut session, &window, ModelFormat::Gguf, &fixture.pec).unwrap();
        let offer = complete_from_executable(&mut session, &window, ticket, &fixture.exe).unwrap();
        assert!(confirm_from_pec(
            &mut session,
            &window,
            offer.handle,
            ModelFormat::Gguf,
            &fixture.pec
        )
        .is_ok());
        // A stale window generation cannot use the session.
        let stale = HostWindow::new("main", 0);
        assert_eq!(
            begin_from_pec(&mut session, &stale, ModelFormat::Gguf, &fixture.pec).unwrap_err(),
            HostFlowError::WindowUnavailable
        );
    }

    #[test]
    fn pec_reread_failures_consume_pending_plan_and_reselect_works() {
        let fixture = Fixture::new(PEC, b"inert-executable");
        let window = host_window();
        let mut session = HostBindingSession::new("main");
        let too_large = format!(
            "{}{}",
            PEC,
            " ".repeat(MAX_PEC_BYTES + 1 - PEC.len())
        );

        let mut assert_consumes = |expected: HostFlowError, mutate: &dyn Fn(&Path)| {
            let ticket =
                begin_from_pec(&mut session, &window, ModelFormat::Gguf, &fixture.pec).unwrap();
            let offer =
                complete_from_executable(&mut session, &window, ticket, &fixture.exe).unwrap();
            mutate(&fixture.pec);
            assert_eq!(
                confirm_from_pec(
                    &mut session,
                    &window,
                    offer.handle,
                    ModelFormat::Gguf,
                    &fixture.pec
                )
                .unwrap_err(),
                expected,
                "reread failure must be reported"
            );
            assert!(
                session.offer(&window).is_none(),
                "reread failure must consume and release the pending plan"
            );
            // Restoring the original file must not revive the old confirmation ticket.
            std::fs::write(&fixture.pec, PEC).unwrap();
            assert_eq!(
                confirm_from_pec(
                    &mut session,
                    &window,
                    offer.handle,
                    ModelFormat::Gguf,
                    &fixture.pec
                )
                .unwrap_err(),
                HostFlowError::Binding,
                "old ticket must remain unusable after the file is restored"
            );
            assert!(session.offer(&window).is_none());
            // A fresh explicit selection is still valid after the failed attempt.
            let ticket =
                begin_from_pec(&mut session, &window, ModelFormat::Gguf, &fixture.pec).unwrap();
            let fresh =
                complete_from_executable(&mut session, &window, ticket, &fixture.exe).unwrap();
            assert!(confirm_from_pec(
                &mut session,
                &window,
                fresh.handle,
                ModelFormat::Gguf,
                &fixture.pec
            )
            .is_ok());
        };

        assert_consumes(HostFlowError::PecRead, &|path| {
            std::fs::remove_file(path).unwrap();
        });
        assert_consumes(HostFlowError::PecTooLarge, &|path| {
            std::fs::write(path, &too_large).unwrap();
        });
        assert_consumes(HostFlowError::PecInvalid, &|path| {
            std::fs::write(path, [0x7b, 0xff, 0xfe, 0x7d]).unwrap();
        });
    }

    #[test]
    fn stale_window_reread_failure_cannot_clear_newer_plan() {
        let fixture = Fixture::new(PEC, b"inert-executable");
        let mut session = HostBindingSession::new("main");
        let new_window = HostWindow::new("main", 2);
        let ticket =
            begin_from_pec(&mut session, &new_window, ModelFormat::Gguf, &fixture.pec).unwrap();
        let offer =
            complete_from_executable(&mut session, &new_window, ticket, &fixture.exe).unwrap();
        let stale_window = HostWindow::new("main", 1);
        let missing = fixture._dir.path().join("PRIVATE-MISSING");
        assert_eq!(
            confirm_from_pec(
                &mut session,
                &stale_window,
                offer.handle,
                ModelFormat::Gguf,
                &missing
            )
            .unwrap_err(),
            HostFlowError::PecRead
        );
        assert!(
            session.offer(&new_window).is_some(),
            "an old callback's failed reread must not clear the newer window's plan"
        );
        assert!(confirm_from_pec(
            &mut session,
            &new_window,
            offer.handle,
            ModelFormat::Gguf,
            &fixture.pec
        )
        .is_ok());
        assert!(session.offer(&new_window).is_none());
    }

    #[test]
    fn menu_ids_and_error_keys_are_stable_and_fixed() {
        for (format, id) in [
            (ModelFormat::Gguf, MENU_ID_GGUF),
            (ModelFormat::StrataPack, MENU_ID_STRATA_PACK),
            (ModelFormat::BasaltPack, MENU_ID_BASALT_PACK),
            (ModelFormat::SherpaOnnx, MENU_ID_SHERPA_ONNX),
        ] {
            assert_eq!(format_from_menu_id(id), Some(format));
            assert_eq!(menu_id_for(format), id);
            assert_eq!(menu_action_from_id(id), Some(MenuAction::ReadOnly(format)));
            assert!(handles_menu_id(id));
        }
        for (format, id) in [
            (ModelFormat::Gguf, REGISTRATION_ID_GGUF),
            (ModelFormat::StrataPack, REGISTRATION_ID_STRATA_PACK),
            (ModelFormat::BasaltPack, REGISTRATION_ID_BASALT_PACK),
            (ModelFormat::SherpaOnnx, REGISTRATION_ID_SHERPA_ONNX),
        ] {
            assert_eq!(registration_format_from_menu_id(id), Some(format));
            assert_eq!(registration_menu_id_for(format), id);
            assert_eq!(format_from_menu_id(id), None);
            assert_eq!(menu_action_from_id(id), Some(MenuAction::Register(format)));
            assert!(handles_menu_id(id));
        }
        assert_eq!(registration_format_from_menu_id(REGISTRATION_REVOKE_ID), None);
        assert_eq!(
            registration_format_from_menu_id("custom-engine-registration-unknown"),
            None
        );
        assert_eq!(
            menu_action_from_id(REGISTRATION_REVOKE_ID),
            Some(MenuAction::Revoke)
        );
        assert!(handles_menu_id(REGISTRATION_REVOKE_ID));
        assert!(!handles_menu_id("show"));
        assert!(!handles_menu_id("quit"));
        assert_eq!(format_from_menu_id("custom-engine-binding-unknown"), None);
        assert_eq!(format_from_menu_id("show"), None);
        assert_eq!(format_from_menu_id("quit"), None);
        assert!(MENU_ID_GGUF.starts_with("custom-engine-binding:"));
        assert!(REGISTRATION_ID_GGUF.starts_with("custom-engine-registration:"));
        assert!(REGISTRATION_REVOKE_ID.starts_with("custom-engine-registration:"));
        assert_eq!(SUBMENU_ID, "custom-engine-binding-menu");
    }
}
