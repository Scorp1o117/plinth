//! Read-only local-executable binding plan for an untrusted custom engine description.
//!
//! This mirrors the in-memory part of the Python engine-package binding contract
//! (`tools/engine-package/binding.py`): a plan binds one full `Description`, one selected
//! [`ModelFormat`], and the identity/fingerprint of an explicitly selected local file, and
//! rechecks the description, format and file before a single confirmation. A changed or
//! unavailable input invalidates the plan and requires a new selection.
//!
//! It deliberately does **not** persist anything, add the plan to a registry, execute the
//! selected file, grant trust or authorization, add filesystem permissions, or change any
//! public JSON/CLI/IPC protocol. The selected path is private and redacted from debug/error
//! output and from the safe summary. No file is written or created.
//!
//! The full description identity is its canonical `Description::export()` text (including
//! ordered arguments/formats and the relative executable declaration); two descriptions
//! that merely share an `engine_id` are distinct. Unknown capabilities never block a plan;
//! only an independently observed, proven `Support::No` does, matching the Plinth contract.

use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use plinth_runtime::cache_guard::open_local_cache_content;
use plinth_runtime::filelock::file_identity;
use sha2::{Digest, Sha256};

use super::custom::Description;
use super::{Capabilities, ManifestTrust, ModelFormat, Support};

/// Domain separator for the in-memory confirmation token. This is not a trust or
/// authorization token and is never persisted.
const CONFIRMATION_DOMAIN: &[u8] = b"plinth.custom-engine-local-binding/v1\0";

/// Safe, redacted support state for a binding plan. Unlike `Support`, it never carries
/// an arbitrary diagnostic string that could contain a path or untrusted text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BindingSupport {
    Yes,
    No,
    Unknown,
}

impl BindingSupport {
    /// Only a proven no blocks; unknown is not a refusal.
    pub fn blocks(self) -> bool {
        matches!(self, Self::No)
    }

    pub fn is_unknown(self) -> bool {
        matches!(self, Self::Unknown)
    }

    fn from_support(support: &Support) -> Self {
        match support {
            Support::Yes => Self::Yes,
            Support::No { .. } => Self::No,
            Support::Unknown { .. } => Self::Unknown,
        }
    }
}

/// Fixed, sanitized errors. No variant carries a path, executable, engine name, argument
/// or input text, so `Display` and `Debug` cannot echo them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingError {
    InvalidDescription,
    InvalidSelection,
    UnreadableSelection,
    UnsupportedFormat,
    Cancelled,
    Consumed,
    ConfirmationMismatch,
    DescriptionChanged,
    FormatChanged,
    FileChanged,
}

impl BindingError {
    /// Whether the user must select the description and/or executable again. A proven
    /// unsupported format is the one case that is a capability refusal, not a stale plan.
    pub fn requires_reselect(self) -> bool {
        !matches!(self, Self::UnsupportedFormat)
    }
}

impl fmt::Display for BindingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidDescription => {
                "the engine description is invalid or changed; select the description and executable again"
            }
            Self::InvalidSelection => {
                "choose an absolute local regular executable file without links or cloud placeholders"
            }
            Self::UnreadableSelection => {
                "the selected executable could not be read; select it again"
            }
            Self::UnsupportedFormat => {
                "the build reports that it does not read this model format"
            }
            Self::Cancelled => {
                "this binding plan was cancelled; select the description and executable again"
            }
            Self::Consumed => {
                "this binding plan was already confirmed or replaced; select the description and executable again"
            }
            Self::ConfirmationMismatch => {
                "the confirmation does not match this selection; preview and confirm it again"
            }
            Self::DescriptionChanged => {
                "the engine description changed; select the description and executable again"
            }
            Self::FormatChanged => {
                "the model format changed; select the description and executable again"
            }
            Self::FileChanged => {
                "the selected executable changed or is no longer available; select it again"
            }
        })
    }
}

impl std::error::Error for BindingError {}

/// Redacted summary safe for a desktop preview/list or future consumer. It contains no
/// path, executable declaration, raw arguments, engine id or description text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingSummary {
    pub format: ModelFormat,
    pub declared: bool,
    pub support: BindingSupport,
    /// Always `ManifestTrust::External` for a custom description.
    pub trust: ManifestTrust,
    pub loadable: bool,
    pub authorized: bool,
    pub executed: bool,
    pub description_sha256: String,
    pub selected_file_sha256: String,
    pub selected_file_identity: String,
    pub selected_file_size: u64,
    pub confirmation: String,
}

impl BindingSummary {
    fn from_inner(inner: &PlanInner) -> Self {
        Self {
            format: inner.format,
            declared: inner.declared,
            support: inner.support,
            trust: ManifestTrust::External,
            loadable: false,
            authorized: false,
            executed: false,
            description_sha256: inner.description_sha256.clone(),
            selected_file_sha256: inner.file_sha256.clone(),
            selected_file_identity: inner.file_identity.clone(),
            selected_file_size: inner.file_len,
            confirmation: inner.confirmation.clone(),
        }
    }
}

/// A read-only plan pending one explicit confirmation. Creating it reads the selected file
/// to establish its identity/fingerprint; it never writes, runs, persists or authorizes it.
pub struct LocalBindingPlan {
    state: PlanState,
}

enum PlanState {
    Active(PlanInner),
    Cancelled,
    Consumed,
}

struct PlanInner {
    description_export: String,
    description_sha256: String,
    format: ModelFormat,
    declared: bool,
    support: BindingSupport,
    selected_path: PathBuf,
    file_identity: String,
    file_len: u64,
    file_modified: Option<SystemTime>,
    file_sha256: String,
    confirmation: String,
}

impl fmt::Debug for LocalBindingPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut d = f.debug_struct("LocalBindingPlan");
        match &self.state {
            PlanState::Active(inner) => {
                d.field("format", &inner.format)
                    .field("declared", &inner.declared)
                    .field("support", &inner.support)
                    .field("trust", &ManifestTrust::External)
                    .field("loadable", &false)
                    .field("authorized", &false)
                    .field("executed", &false)
                    .field("confirmation", &inner.confirmation);
            }
            PlanState::Cancelled => {
                d.field("state", &"cancelled");
            }
            PlanState::Consumed => {
                d.field("state", &"consumed");
            }
        }
        d.finish()
    }
}

/// The result of one read-only confirmation. It proves the plan's full description,
/// format and selected file still match at that moment; it is not a registration,
/// authorization, trust upgrade or start receipt. The full canonical description is
/// retained privately for `description_matches`, never echoed by debug output.
#[derive(Clone)]
pub struct ConfirmedLocalBinding {
    summary: BindingSummary,
    description_export: String,
}

impl fmt::Debug for ConfirmedLocalBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConfirmedLocalBinding")
            .field("format", &self.summary.format)
            .field("declared", &self.summary.declared)
            .field("support", &self.summary.support)
            .field("trust", &self.summary.trust)
            .field("loadable", &self.summary.loadable)
            .field("authorized", &self.summary.authorized)
            .field("executed", &self.summary.executed)
            .field("description_sha256", &self.summary.description_sha256)
            .field("selected_file_sha256", &self.summary.selected_file_sha256)
            .field("selected_file_identity", &self.summary.selected_file_identity)
            .field("selected_file_size", &self.summary.selected_file_size)
            .field("confirmation", &self.summary.confirmation)
            .finish()
    }
}

impl ConfirmedLocalBinding {
    /// Safe summary; no path, raw declaration or argument values.
    pub fn summary(&self) -> &BindingSummary {
        &self.summary
    }

    /// Whether this confirmed binding was made from the exact full description identity.
    /// Reuses `Description::export()` canonicalization; never matches by `engine_id` alone.
    pub fn description_matches(&self, description: &Description) -> bool {
        description
            .export()
            .is_ok_and(|export| export == self.description_export)
    }

    /// Explicitly always false: confirmation is not authorization or registration.
    pub fn authorized(&self) -> bool {
        false
    }

    /// Explicitly always false: nothing was executed.
    pub fn executed(&self) -> bool {
        false
    }

    /// Explicitly always false: a custom description remains external.
    pub fn loadable(&self) -> bool {
        false
    }

    pub fn confirmation(&self) -> &str {
        &self.summary.confirmation
    }
}

impl LocalBindingPlan {
    /// Plan a binding from one JSON description, one selected format and one explicitly
    /// selected absolute local executable path.
    ///
    /// Unknown capabilities (including `None` or `Capabilities::unknown()`) never block.
    /// A proven `Support::No` is refused before the selected file is read. The returned
    /// plan holds the full canonical description identity, format and selected file
    /// identity/fingerprint in memory only; it does not run or persist anything.
    pub fn plan(
        description_json: &str,
        format: ModelFormat,
        selected_executable: &Path,
        observed: Option<&Capabilities>,
    ) -> Result<Self, BindingError> {
        let description = Description::import(description_json)
            .map_err(|_| BindingError::InvalidDescription)?;
        Self::plan_description(&description, format, selected_executable, observed)
    }

    /// Same as [`plan`](Self::plan) for a caller that already holds an imported
    /// [`Description`].
    pub fn plan_description(
        description: &Description,
        format: ModelFormat,
        selected_executable: &Path,
        observed: Option<&Capabilities>,
    ) -> Result<Self, BindingError> {
        let preview = description.preview(format, observed);
        if preview.support.blocks() {
            return Err(BindingError::UnsupportedFormat);
        }
        let support = BindingSupport::from_support(&preview.support);
        let description_export = description
            .export()
            .map_err(|_| BindingError::InvalidDescription)?;
        let description_sha256 = sha256_hex(description_export.as_bytes());
        let selected = inspect_selected_file(selected_executable).map_err(|why| match why {
            SelectionProblem::Invalid => BindingError::InvalidSelection,
            SelectionProblem::Unreadable => BindingError::UnreadableSelection,
            SelectionProblem::Changed => BindingError::FileChanged,
        })?;
        let confirmation = compute_confirmation(
            &description_export,
            format,
            preview.declared,
            support,
            selected_executable,
            &selected,
        );
        Ok(Self {
            state: PlanState::Active(PlanInner {
                description_export,
                description_sha256,
                format,
                declared: preview.declared,
                support,
                selected_path: selected_executable.to_path_buf(),
                file_identity: selected.identity,
                file_len: selected.len,
                file_modified: selected.modified,
                file_sha256: selected.sha256,
                confirmation,
            }),
        })
    }

    /// Redacted safe summary, or `None` after cancellation/consumption.
    pub fn summary(&self) -> Option<BindingSummary> {
        match &self.state {
            PlanState::Active(inner) => Some(BindingSummary::from_inner(inner)),
            _ => None,
        }
    }

    /// Hex confirmation token for this exact pending plan, or `None` after cancellation.
    pub fn confirmation(&self) -> Option<&str> {
        match &self.state {
            PlanState::Active(inner) => Some(inner.confirmation.as_str()),
            _ => None,
        }
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self.state, PlanState::Cancelled)
    }

    pub fn is_consumed(&self) -> bool {
        matches!(self.state, PlanState::Consumed)
    }

    /// Drop the pending plan. No file is modified, no process runs, and later confirmation
    /// fails with [`BindingError::Cancelled`] (a new selection/plan is required).
    pub fn cancel(&mut self) {
        if matches!(self.state, PlanState::Active(_)) {
            self.state = PlanState::Cancelled;
        }
    }

    /// Consume the pending plan and confirm it against the current description, format and
    /// selected file. The plan is consumed even on failure, so a stale or changed selection
    /// always requires a fresh plan/reselection. No execution, write, persistence or
    /// authorization occurs.
    pub fn confirm(
        &mut self,
        current_description_json: &str,
        current_format: ModelFormat,
        confirmation: &str,
    ) -> Result<ConfirmedLocalBinding, BindingError> {
        let inner = self.take_active()?;
        let current = Description::import(current_description_json)
            .map_err(|_| BindingError::InvalidDescription)?;
        verify_and_confirm(inner, &current, current_format, confirmation)
    }

    /// Same as [`confirm`](Self::confirm) for a caller holding an imported [`Description`].
    pub fn confirm_description(
        &mut self,
        current_description: &Description,
        current_format: ModelFormat,
        confirmation: &str,
    ) -> Result<ConfirmedLocalBinding, BindingError> {
        let inner = self.take_active()?;
        verify_and_confirm(inner, current_description, current_format, confirmation)
    }

    fn take_active(&mut self) -> Result<PlanInner, BindingError> {
        match std::mem::replace(&mut self.state, PlanState::Consumed) {
            PlanState::Active(inner) => Ok(inner),
            PlanState::Cancelled => {
                self.state = PlanState::Cancelled;
                Err(BindingError::Cancelled)
            }
            PlanState::Consumed => {
                self.state = PlanState::Consumed;
                Err(BindingError::Consumed)
            }
        }
    }
}

fn verify_and_confirm(
    inner: PlanInner,
    current_description: &Description,
    current_format: ModelFormat,
    confirmation: &str,
) -> Result<ConfirmedLocalBinding, BindingError> {
    if !constant_time_eq(inner.confirmation.as_bytes(), confirmation.as_bytes()) {
        return Err(BindingError::ConfirmationMismatch);
    }
    if current_format != inner.format {
        return Err(BindingError::FormatChanged);
    }
    let current_export = current_description
        .export()
        .map_err(|_| BindingError::InvalidDescription)?;
    if current_export != inner.description_export
        || sha256_hex(current_export.as_bytes()) != inner.description_sha256
    {
        return Err(BindingError::DescriptionChanged);
    }
    let current_file =
        inspect_selected_file(&inner.selected_path).map_err(|_| BindingError::FileChanged)?;
    if current_file.identity != inner.file_identity
        || current_file.len != inner.file_len
        || current_file.modified != inner.file_modified
        || current_file.sha256 != inner.file_sha256
    {
        return Err(BindingError::FileChanged);
    }
    let summary = BindingSummary::from_inner(&inner);
    Ok(ConfirmedLocalBinding {
        summary,
        description_export: inner.description_export,
    })
}

#[derive(Clone, PartialEq, Eq)]
struct SelectedFile {
    identity: String,
    len: u64,
    modified: Option<SystemTime>,
    sha256: String,
}

enum SelectionProblem {
    Invalid,
    Unreadable,
    Changed,
}

/// Open only a local regular file selected explicitly by the user, hash its bytes without
/// executing them, and verify the handle and path still identify the same unchanged file.
/// Reuses the runtime's no-recall/symlink-safe local content guard.
fn inspect_selected_file(path: &Path) -> Result<SelectedFile, SelectionProblem> {
    if !path.is_absolute() || path.as_os_str().is_empty() {
        return Err(SelectionProblem::Invalid);
    }
    let mut file = open_local_cache_content(path).ok_or(SelectionProblem::Invalid)?;
    let before = file.metadata().map_err(|_| SelectionProblem::Invalid)?;
    if !before.is_file() {
        return Err(SelectionProblem::Invalid);
    }
    let identity = file_identity(&file)
        .ok_or(SelectionProblem::Invalid)?
        .token();
    let len = before.len();
    let modified = before.modified().ok();
    let sha256 = hash_reader(&mut file).map_err(|_| SelectionProblem::Unreadable)?;
    let after = file.metadata().map_err(|_| SelectionProblem::Changed)?;
    if after.len() != len
        || after.modified().ok() != modified
        || file_identity(&file).map(|id| id.token()) != Some(identity.clone())
    {
        return Err(SelectionProblem::Changed);
    }
    drop(file);
    // Re-check the path after hashing without reading content again: an atomic replacement
    // during hashing must invalidate the selection rather than bind the old handle's bytes
    // to the path's new object.
    let current = open_local_cache_content(path).ok_or(SelectionProblem::Changed)?;
    let current_meta = current.metadata().map_err(|_| SelectionProblem::Changed)?;
    let current_identity = file_identity(&current)
        .ok_or(SelectionProblem::Changed)?
        .token();
    if current_identity != identity
        || current_meta.len() != len
        || current_meta.modified().ok() != modified
    {
        return Err(SelectionProblem::Changed);
    }
    Ok(SelectedFile { identity, len, modified, sha256 })
}

fn hash_reader(reader: &mut std::fs::File) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn compute_confirmation(
    description_export: &str,
    format: ModelFormat,
    declared: bool,
    support: BindingSupport,
    selected_path: &Path,
    selected: &SelectedFile,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(CONFIRMATION_DOMAIN);
    hash_bytes(&mut hasher, description_export.as_bytes());
    hash_bytes(&mut hasher, format_tag(format).as_bytes());
    hasher.update([u8::from(declared), support_tag(support)]);
    hash_bytes(&mut hasher, selected_path.as_os_str().as_encoded_bytes());
    hash_bytes(&mut hasher, selected.identity.as_bytes());
    hasher.update(selected.len.to_le_bytes());
    hash_modified(&mut hasher, selected.modified);
    hash_bytes(&mut hasher, selected.sha256.as_bytes());
    hex::encode(hasher.finalize())
}

fn hash_bytes(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn hash_modified(hasher: &mut Sha256, modified: Option<SystemTime>) {
    match modified {
        None => hasher.update([0u8]),
        Some(time) => match time.duration_since(UNIX_EPOCH) {
            Ok(duration) => {
                hasher.update([1u8]);
                hasher.update(duration.as_secs().to_le_bytes());
                hasher.update(duration.subsec_nanos().to_le_bytes());
            }
            Err(error) => {
                let duration = error.duration();
                hasher.update([2u8]);
                hasher.update(duration.as_secs().to_le_bytes());
                hasher.update(duration.subsec_nanos().to_le_bytes());
            }
        },
    }
}

fn format_tag(format: ModelFormat) -> &'static str {
    match format {
        ModelFormat::Gguf => "gguf",
        ModelFormat::StrataPack => "strata_pack",
        ModelFormat::BasaltPack => "basalt_pack",
        ModelFormat::SherpaOnnx => "sherpa_onnx",
    }
}

fn support_tag(support: BindingSupport) -> u8 {
    match support {
        BindingSupport::Yes => 1,
        BindingSupport::No => 2,
        BindingSupport::Unknown => 3,
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in a.iter().zip(b) {
        diff |= left ^ right;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::FormatSupport;
    use std::fs;
    use std::io::{Seek, SeekFrom, Write};
    use std::path::PathBuf;

    const DESC_A: &str = r#"{"schema":1,"contract":"plinth.engine/v1","engine_id":"same-name","executable":"bin/PRIVATE-REL-EXEC-A","args":["--model","{model}","--port","{port}"],"formats":["gguf"]}"#;
    const DESC_A_ALT: &str = r#"{
        "formats": ["gguf"],
        "args": ["--model", "{model}", "--port", "{port}"],
        "executable": "bin/PRIVATE-REL-EXEC-A",
        "engine_id": "same-name",
        "contract": "plinth.engine/v1",
        "schema": 1
    }"#;
    const DESC_B: &str = r#"{"schema":1,"contract":"plinth.engine/v1","engine_id":"same-name","executable":"bin/PRIVATE-REL-EXEC-B","args":["--model","{model}","--port","{port}","--host","{loopback}"],"formats":["gguf","basalt_pack"]}"#;
    const DESC_UNDECLARED: &str = r#"{"schema":1,"contract":"plinth.engine/v1","engine_id":"same-name","executable":"bin/PRIVATE-REL-EXEC-A","args":["--model","{model}","--port","{port}"],"formats":[]}"#;

    struct Fixture {
        _dir: tempfile::TempDir,
        path: PathBuf,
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

        fn entries(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(self._dir.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }
    }

    fn token_of(plan: &LocalBindingPlan) -> String {
        plan.confirmation().unwrap().to_string()
    }

    #[test]
    fn full_description_identity_separates_same_name_and_canonicalizes_whitespace() {
        let fixture = Fixture::new("PRIVATE-SELECTED-EXEC-A", b"inert-fixture-never-executed-A");
        let plan_a = LocalBindingPlan::plan(DESC_A, ModelFormat::Gguf, &fixture.path, None)
            .expect("plan A");
        let token_a = token_of(&plan_a);
        let summary_a = plan_a.summary().unwrap();
        assert_eq!(summary_a.description_sha256.len(), 64);
        assert_eq!(summary_a.selected_file_sha256.len(), 64);
        assert_eq!(summary_a.confirmation, token_a);
        assert_eq!(summary_a.format, ModelFormat::Gguf);
        assert!(summary_a.declared);
        assert_eq!(summary_a.support, BindingSupport::Unknown);
        assert!(summary_a.support.is_unknown());
        assert!(!summary_a.support.blocks());
        assert_eq!(summary_a.trust, ManifestTrust::External);
        assert!(!summary_a.loadable && !summary_a.authorized && !summary_a.executed);

        // Whitespace/field order are not a different declaration: full canonical identity matches.
        let plan_alt = LocalBindingPlan::plan(DESC_A_ALT, ModelFormat::Gguf, &fixture.path, None)
            .expect("plan canonical alternative");
        assert_eq!(plan_alt.confirmation(), Some(token_a.as_str()));
        let confirmed_alt = {
            let mut p = plan_alt;
            p.confirm(DESC_A_ALT, ModelFormat::Gguf, &token_a).unwrap()
        };
        assert!(confirmed_alt.description_matches(&Description::import(DESC_A_ALT).unwrap()));
        assert!(confirmed_alt.description_matches(&Description::import(DESC_A).unwrap()));
        assert!(!confirmed_alt.authorized() && !confirmed_alt.executed() && !confirmed_alt.loadable());

        // Same engine_id with a changed declaration is rejected as stale, and its plan differs.
        let plan_b = LocalBindingPlan::plan(DESC_B, ModelFormat::Gguf, &fixture.path, None)
            .expect("plan B");
        assert_ne!(plan_b.confirmation().unwrap(), token_a);
        assert_ne!(
            plan_b.summary().unwrap().description_sha256,
            summary_a.description_sha256
        );
        let mut stale = LocalBindingPlan::plan(DESC_A, ModelFormat::Gguf, &fixture.path, None)
            .unwrap();
        let stale_token = token_of(&stale);
        let error = stale.confirm(DESC_B, ModelFormat::Gguf, &stale_token).unwrap_err();
        assert_eq!(error, BindingError::DescriptionChanged);
        assert!(error.requires_reselect());
        assert!(error.to_string().contains("select"));
        assert!(stale.summary().is_none(), "a failed confirmation consumes the plan");
        assert_eq!(
            stale.confirm(DESC_A, ModelFormat::Gguf, &stale_token).unwrap_err(),
            BindingError::Consumed
        );

        // Format is part of the binding: a different selected format requires a new plan.
        let mut wrong_format = LocalBindingPlan::plan(DESC_A, ModelFormat::Gguf, &fixture.path, None)
            .unwrap();
        let wrong_token = token_of(&wrong_format);
        let error = wrong_format
            .confirm(DESC_A, ModelFormat::BasaltPack, &wrong_token)
            .unwrap_err();
        assert_eq!(error, BindingError::FormatChanged);
        assert!(error.requires_reselect());
        assert!(error.to_string().contains("select"));
        assert!(wrong_format.summary().is_none());

        let confirmed_b_token = token_of(&plan_b);
        let mut confirmed_b = plan_b;
        let confirmed = confirmed_b
            .confirm(DESC_B, ModelFormat::Gguf, &confirmed_b_token)
            .unwrap();
        assert!(confirmed.description_matches(&Description::import(DESC_B).unwrap()));
        assert!(!confirmed.description_matches(&Description::import(DESC_A).unwrap()));
        assert_eq!(confirmed.summary().selected_file_sha256, summary_a.selected_file_sha256);
    }

    #[test]
    fn selected_file_replacement_content_change_and_missing_file_require_reselect() {
        let original = b"inert-fixture-never-executed-original";
        let fixture = Fixture::new("PRIVATE-SELECTED-EXEC-A", original);
        let before_entries = fixture.entries();

        // A successful confirmation is read-only and leaves the fixture untouched.
        let mut plan = LocalBindingPlan::plan(DESC_A, ModelFormat::Gguf, &fixture.path, None)
            .unwrap();
        let token = token_of(&plan);
        let confirmed = plan
            .confirm(DESC_A, ModelFormat::Gguf, &token)
            .unwrap();
        assert_eq!(fixture.bytes(), original);
        assert_eq!(fixture.entries(), before_entries);
        assert!(!confirmed.summary().loadable);
        assert!(!confirmed.summary().authorized);
        assert!(!confirmed.summary().executed);

        // In-place rewrite with the same length (and restored mtime where possible) is detected
        // by content digest, not only by metadata.
        let mut plan = LocalBindingPlan::plan(DESC_A, ModelFormat::Gguf, &fixture.path, None)
            .unwrap();
        let token = token_of(&plan);
        let before = fs::metadata(&fixture.path).unwrap();
        let len = before.len() as usize;
        let mut changed = original.to_vec();
        changed[0] ^= 0x01;
        assert_eq!(changed.len(), len);
        {
            let mut file = fs::OpenOptions::new().write(true).open(&fixture.path).unwrap();
            file.seek(SeekFrom::Start(0)).unwrap();
            file.write_all(&changed).unwrap();
            let mut times = fs::FileTimes::new();
            if let Ok(atime) = before.accessed() {
                times = times.set_accessed(atime);
            }
            if let Ok(mtime) = before.modified() {
                times = times.set_modified(mtime);
            }
            let _ = file.set_times(times);
        }
        let error = plan.confirm(DESC_A, ModelFormat::Gguf, &token).unwrap_err();
        assert_eq!(error, BindingError::FileChanged);
        assert!(error.requires_reselect());
        assert!(error.to_string().contains("select"));
        assert!(plan.summary().is_none());
        assert_eq!(
            plan.confirm(DESC_A, ModelFormat::Gguf, &token).unwrap_err(),
            BindingError::Consumed,
            "a changed file cannot be retried with the same plan"
        );

        // A same-bytes replacement with a new file identity still invalidates the selection.
        let replacement = fixture._dir.path().join("replacement");
        fs::write(&replacement, &changed).unwrap();
        let mut plan = LocalBindingPlan::plan(DESC_A, ModelFormat::Gguf, &fixture.path, None)
            .unwrap();
        let token = token_of(&plan);
        #[cfg(windows)]
        let _ = fs::remove_file(&fixture.path);
        fs::rename(&replacement, &fixture.path).unwrap();
        assert_eq!(fixture.bytes(), changed);
        let error = plan.confirm(DESC_A, ModelFormat::Gguf, &token).unwrap_err();
        assert_eq!(error, BindingError::FileChanged);
        assert!(plan.summary().is_none());

        // A missing file invalidates an otherwise matching plan.
        let mut plan = LocalBindingPlan::plan(DESC_A, ModelFormat::Gguf, &fixture.path, None)
            .unwrap();
        let token = token_of(&plan);
        fs::remove_file(&fixture.path).unwrap();
        let error = plan.confirm(DESC_A, ModelFormat::Gguf, &token).unwrap_err();
        assert_eq!(error, BindingError::FileChanged);
        assert!(error.to_string().contains("select"));
        assert!(plan.summary().is_none());
    }

    #[test]
    fn invalid_paths_are_rejected_without_partial_state() {
        let fixture = Fixture::new("PRIVATE-SELECTED-EXEC-A", b"inert");
        assert_eq!(
            LocalBindingPlan::plan(DESC_A, ModelFormat::Gguf, Path::new("relative/exe"), None)
                .unwrap_err(),
            BindingError::InvalidSelection
        );
        let missing = fixture._dir.path().join("PRIVATE-MISSING");
        assert_eq!(
            LocalBindingPlan::plan(DESC_A, ModelFormat::Gguf, &missing, None).unwrap_err(),
            BindingError::InvalidSelection
        );
        let dir = fixture._dir.path().join("PRIVATE-DIRECTORY");
        fs::create_dir(&dir).unwrap();
        assert_eq!(
            LocalBindingPlan::plan(DESC_A, ModelFormat::Gguf, &dir, None).unwrap_err(),
            BindingError::InvalidSelection
        );
        // No invalid selection created a temporary file or changed the fixture directory.
        assert!(fixture.entries().iter().all(|name| !name.contains("plinth")));
    }

    #[test]
    fn invalid_description_at_plan_or_confirm_requires_reselect() {
        let fixture = Fixture::new("PRIVATE-SELECTED-EXEC-A", b"inert");
        let invalid = r#"{"schema":1,"contract":"plinth.engine/v1","engine_id":"same-name","executable":"bin/PRIVATE-REL-EXEC-A","args":["--model","{model}","--port","{port}"],"formats":["gguf"],"trust":"private"}"#;
        assert_eq!(
            LocalBindingPlan::plan(invalid, ModelFormat::Gguf, &fixture.path, None).unwrap_err(),
            BindingError::InvalidDescription
        );
        let mut plan = LocalBindingPlan::plan(DESC_A, ModelFormat::Gguf, &fixture.path, None)
            .unwrap();
        let token = token_of(&plan);
        let error = plan.confirm(invalid, ModelFormat::Gguf, &token).unwrap_err();
        assert_eq!(error, BindingError::InvalidDescription);
        assert!(error.requires_reselect());
        assert!(error.to_string().contains("select"));
        assert!(plan.summary().is_none());
        assert_eq!(fixture.bytes(), b"inert");
    }

    #[test]
    fn synthetic_reparse_and_remote_placeholder_are_rejected_on_every_platform() {
        use plinth_runtime::cache_guard::{test_hooks, SyntheticReparse};
        const REPARSE_ATTRIBUTE: u32 = 0x400;
        const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
        const TAG_SYMLINK: u32 = 0xA000_000C;
        const TAG_MOUNT_POINT: u32 = 0xA000_0003;
        const TAG_CLOUD: u32 = 0x9000_001A;
        fn with_rule<R>(
            path: &Path,
            rule: SyntheticReparse,
            action: impl FnOnce() -> R,
        ) -> R {
            let target = path.to_path_buf();
            test_hooks::with_rule(move |p| (p == target).then_some(rule), action)
        }

        let fixture = Fixture::new("PRIVATE-SELECTED-EXEC-A", b"inert-fixture");
        let mut plan = LocalBindingPlan::plan(DESC_A, ModelFormat::Gguf, &fixture.path, None)
            .unwrap();
        let token = token_of(&plan);
        for (rule, label) in [
            (
                SyntheticReparse::TagWithAttributes {
                    tag: TAG_SYMLINK,
                    attributes: REPARSE_ATTRIBUTE,
                },
                "symlink reparse tag",
            ),
            (
                SyntheticReparse::TagWithAttributes {
                    tag: TAG_MOUNT_POINT,
                    attributes: REPARSE_ATTRIBUTE,
                },
                "junction reparse tag",
            ),
            (
                SyntheticReparse::TagWithAttributes {
                    tag: TAG_CLOUD,
                    attributes: REPARSE_ATTRIBUTE | RECALL_ON_DATA_ACCESS,
                },
                "remote cloud placeholder",
            ),
            (SyntheticReparse::Unreadable, "unreadable reparse tag"),
        ] {
            let error = with_rule(&fixture.path, rule, || {
                LocalBindingPlan::plan(DESC_A, ModelFormat::Gguf, &fixture.path, None)
                    .expect_err("a protected path must not be selected")
            });
            assert_eq!(error, BindingError::InvalidSelection, "{label}");
            let mut fresh = LocalBindingPlan::plan(DESC_A, ModelFormat::Gguf, &fixture.path, None)
                .unwrap();
            let fresh_token = token_of(&fresh);
            let error = with_rule(&fixture.path, rule, || {
                fresh
                    .confirm(DESC_A, ModelFormat::Gguf, &fresh_token)
                    .unwrap_err()
            });
            assert_eq!(error, BindingError::FileChanged, "{label}");
            assert!(fresh.summary().is_none(), "{label}: plan consumed");
        }
        let error = with_rule(
            &fixture.path,
            SyntheticReparse::TagWithAttributes {
                tag: TAG_SYMLINK,
                attributes: REPARSE_ATTRIBUTE,
            },
            || plan.confirm(DESC_A, ModelFormat::Gguf, &token).unwrap_err(),
        );
        assert_eq!(error, BindingError::FileChanged);
        assert!(plan.summary().is_none());
        assert_eq!(fixture.bytes(), b"inert-fixture");
    }

    #[cfg(unix)]
    #[test]
    fn links_are_neither_selected_nor_confirmed() {
        use std::os::unix::fs::symlink;
        let fixture = Fixture::new("PRIVATE-SELECTED-EXEC-A", b"inert");
        let target = fixture._dir.path().join("PRIVATE-TARGET");
        fs::write(&target, b"inert-target").unwrap();
        let mut plan = LocalBindingPlan::plan(DESC_A, ModelFormat::Gguf, &fixture.path, None)
            .unwrap();
        let token = token_of(&plan);
        fs::remove_file(&fixture.path).unwrap();
        symlink(&target, &fixture.path).unwrap();
        let error = plan.confirm(DESC_A, ModelFormat::Gguf, &token).unwrap_err();
        assert_eq!(error, BindingError::FileChanged);
        assert_eq!(
            LocalBindingPlan::plan(DESC_A, ModelFormat::Gguf, &fixture.path, None).unwrap_err(),
            BindingError::InvalidSelection
        );
        assert_eq!(fs::read(&target).unwrap(), b"inert-target");
    }

    #[test]
    fn cancel_and_wrong_confirmation_require_a_new_plan() {
        let fixture = Fixture::new("PRIVATE-SELECTED-EXEC-A", b"inert");
        let mut plan = LocalBindingPlan::plan(DESC_A, ModelFormat::Gguf, &fixture.path, None)
            .unwrap();
        let token = token_of(&plan);
        assert!(plan.summary().is_some());
        plan.cancel();
        assert!(plan.is_cancelled());
        assert!(plan.summary().is_none());
        assert!(plan.confirmation().is_none());
        let error = plan.confirm(DESC_A, ModelFormat::Gguf, &token).unwrap_err();
        assert_eq!(error, BindingError::Cancelled);
        assert!(error.requires_reselect());
        assert!(error.to_string().contains("select"));
        assert_eq!(fixture.bytes(), b"inert");

        let mut plan = LocalBindingPlan::plan(DESC_A, ModelFormat::Gguf, &fixture.path, None)
            .unwrap();
        let real_token = token_of(&plan);
        let error = plan
            .confirm(DESC_A, ModelFormat::Gguf, &"0".repeat(64))
            .unwrap_err();
        assert_eq!(error, BindingError::ConfirmationMismatch);
        assert!(error.requires_reselect());
        assert_eq!(
            plan.confirm(DESC_A, ModelFormat::Gguf, &real_token).unwrap_err(),
            BindingError::Consumed
        );
    }

    #[test]
    fn unknown_capabilities_do_not_block_and_proven_no_does() {
        let fixture = Fixture::new("PRIVATE-SELECTED-EXEC-A", b"inert");
        let unknown = Capabilities::unknown();
        let mut plan = LocalBindingPlan::plan(
            DESC_A,
            ModelFormat::Gguf,
            &fixture.path,
            Some(&unknown),
        )
        .unwrap();
        assert_eq!(plan.summary().unwrap().support, BindingSupport::Unknown);
        assert!(!plan.summary().unwrap().support.blocks());
        let token = token_of(&plan);
        assert!(plan.confirm(DESC_A, ModelFormat::Gguf, &token).is_ok());

        // An unlisted format with unknown capabilities is still a declaration only, not a refusal.
        let mut plan = LocalBindingPlan::plan(
            DESC_UNDECLARED,
            ModelFormat::Gguf,
            &fixture.path,
            Some(&unknown),
        )
        .unwrap();
        let summary = plan.summary().unwrap();
        assert!(!summary.declared);
        assert_eq!(summary.support, BindingSupport::Unknown);
        assert!(!summary.support.blocks());
        let token = token_of(&plan);
        assert!(plan.confirm(DESC_UNDECLARED, ModelFormat::Gguf, &token).is_ok());

        let mut yes = Capabilities::unknown();
        yes.model_formats = FormatSupport::Known { formats: vec![ModelFormat::Gguf] };
        let mut plan = LocalBindingPlan::plan(
            DESC_A,
            ModelFormat::Gguf,
            &fixture.path,
            Some(&yes),
        )
        .unwrap();
        assert_eq!(plan.summary().unwrap().support, BindingSupport::Yes);
        let token = token_of(&plan);
        assert!(plan.confirm(DESC_A, ModelFormat::Gguf, &token).is_ok());

        let mut unknown_with_text = Capabilities::unknown();
        unknown_with_text.model_formats = FormatSupport::Unknown {
            why: "PRIVATE-CAPABILITY-DIAGNOSTIC".into(),
        };
        let plan = LocalBindingPlan::plan(
            DESC_A,
            ModelFormat::Gguf,
            &fixture.path,
            Some(&unknown_with_text),
        )
        .unwrap();
        assert_eq!(plan.summary().unwrap().support, BindingSupport::Unknown);
        assert!(!format!("{plan:?} | {:?}", plan.summary().unwrap())
            .to_lowercase()
            .contains("private"));

        let mut no = Capabilities::unknown();
        no.model_formats = FormatSupport::Known { formats: vec![ModelFormat::BasaltPack] };
        let error = LocalBindingPlan::plan(
            DESC_A,
            ModelFormat::Gguf,
            &fixture.path,
            Some(&no),
        )
        .unwrap_err();
        assert_eq!(error, BindingError::UnsupportedFormat);
        assert!(!error.requires_reselect());
        assert_eq!(fixture.bytes(), b"inert");
    }

    #[test]
    fn debug_summary_and_errors_do_not_leak_paths_or_declaration_text() {
        let fixture = Fixture::new("PRIVATE-SELECTED-EXEC-A", b"inert-fixture");
        let mut plan = LocalBindingPlan::plan(DESC_A, ModelFormat::Gguf, &fixture.path, None)
            .unwrap();
        let token = token_of(&plan);
        let summary = plan.summary().unwrap();
        let plan_debug = format!("{plan:?}");
        let summary_debug = format!("{summary:?}");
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
        for text in [&plan_debug, &summary_debug] {
            assert!(!text.to_lowercase().contains("private"), "debug leaked fixture name: {text}");
            for raw in &forbidden {
                assert!(!text.contains(raw), "debug leaked {raw}: {text}");
            }
        }
        assert_eq!(token.len(), 64);
        assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(summary.description_sha256.len(), 64);
        assert_eq!(summary.selected_file_sha256.len(), 64);
        assert!(!summary.selected_file_identity.is_empty());

        let confirmed = plan
            .confirm(DESC_A, ModelFormat::Gguf, &token)
            .unwrap();
        let confirmed_debug = format!("{confirmed:?}");
        for text in [&confirmed_debug, &format!("{:?}", confirmed.summary())] {
            assert!(!text.to_lowercase().contains("private"), "confirmed debug leaked: {text}");
            for raw in &forbidden {
                assert!(!text.contains(raw), "confirmed debug leaked {raw}: {text}");
            }
        }

        // Every error variant is fixed text; none can echo the selected path or declaration.
        let errors = [
            BindingError::InvalidDescription,
            BindingError::InvalidSelection,
            BindingError::UnreadableSelection,
            BindingError::UnsupportedFormat,
            BindingError::Cancelled,
            BindingError::Consumed,
            BindingError::ConfirmationMismatch,
            BindingError::DescriptionChanged,
            BindingError::FormatChanged,
            BindingError::FileChanged,
        ];
        for error in errors {
            let text = format!("{error} | {error:?}");
            assert!(!text.to_lowercase().contains("private"), "error leaked: {text}");
            for raw in &forbidden {
                assert!(!text.contains(raw), "error leaked {raw}: {text}");
            }
        }
    }
}
