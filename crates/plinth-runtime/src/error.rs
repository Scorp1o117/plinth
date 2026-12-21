use std::path::PathBuf;

use plinth_core::msg::{Code as C, Coded};
use serde::{Serialize, Serializer};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("i/o error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error(transparent)]
    Core(#[from] plinth_core::Error),

    #[error("json error in {path}: {source}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("invalid request: {0}")]
    InvalidRequest(String),

    #[error("the folder to import is inside the library itself: choose the original folder outside the library")]
    ImportInsideLibrary,

    /// The folder to import holds more files than the scan looks at: it is not a model folder, and the person is told
    /// which folder it was instead of waiting for a walk that would never end.
    #[error("{path} holds more than {files} files: choose the folder of one model" )]
    ImportTooBig { path: PathBuf, files: usize },

    /// A refusal with the sentence the person should read (a model in use, a path that kept changing).
    #[error("{0}")]
    Unsupported(String),

    /// The file the person chose to import is a LoRA adapter (`general.type=adapter`), not a model
    /// (issue #81): importing it as a model would only fail later, inside an engine.
    #[error("{path} is a LoRA adapter, not a model: it holds only the small trained deltas that go on top of a base model, so no engine can run it on its own")]
    AdapterFile { path: PathBuf },

    /// The id this import targets already holds a model made from another folder with other files (issue #145). The
    /// person is told which model is there and where it came from, and replaces it only by asking to.
    #[error("{id} is already in the library (imported from {from}, {files} files) and that folder holds different files than {picked}")]
    ImportConflict {
        id: String,
        /// The folder the earlier import recorded (named `from`, not `source`: this is not a wrapped error).
        from: PathBuf,
        files: usize,
        /// The folder the person picked now (for the log; the message names the model that is there).
        picked: PathBuf,
    },

    /// The same conflict with a model imported by an older Plinth, which wrote the manifest and no
    /// `.plinth-import.json`: there is no source folder to name (issue #145).
    #[error("{id} is already in the library ({files} files) with different files than {picked}; it was imported by an older Plinth, which did not record its source folder")]
    ImportConflictLegacy {
        id: String,
        files: usize,
        picked: PathBuf,
    },

    /// No model folder in the library has this id.
    #[error("no model {0:?} in the library")]
    ModelNotFound(String),

    /// The model, or one of the files it is made of, is loading or running: it cannot be removed now.
    #[error("the model is in use ({0}): stop it first")]
    ModelInUse(String),

    /// The Recycle Bin would not take a source file. That file was not deleted for good, and nothing after it ran.
    #[error("the Recycle Bin could not take {path}: {reason}")]
    RecycleFailed { path: PathBuf, reason: String },

    #[error("settings error: {0}")]
    Settings(String),

    #[error("{0}")]
    SettingsNotSaved(String),

    /// Turning remote access off could not be written down anywhere: not in the settings, not as a withdrawal of the
    /// confirmation record, and not as an entry in the credential store. The next start may open it again.
    #[error("remote access could not be recorded as turned off: {0}")]
    RemoteRevokeUnwritten(String),

    #[error("not enough free space in {dir}: {needed} bytes needed, {available} available")]
    InsufficientSpace { dir: PathBuf, needed: u64, available: u64 },

    #[error(
        "downloaded file does not match the expected sha256 (expected {expected}, got {actual}){}; moved to {quarantined}",
        origin.as_deref().map(|s| format!(" from {s}")).unwrap_or_default()
    )]
    HashMismatch { expected: String, actual: String, quarantined: PathBuf, origin: Option<String> },

    #[error("downloaded {actual} bytes but the server announced {expected}")]
    SizeMismatch { expected: u64, actual: u64 },

    #[error("every endpoint failed: {}", .attempts.join("; "))]
    AllEndpointsFailed { attempts: Vec<String> },

    #[error("remote file changed between endpoints or resumes: {0}")]
    RemoteChanged(String),

    #[error("internal error: {0}")]
    Internal(String),

    #[error("download cancelled")]
    Cancelled,

    #[error("http client error: {0}")]
    Http(String),

    /// The disk budget (`PLINTH_MAX_NEW_BYTES`) refused or stopped a step. Shows as the budget's own sentence.
    #[error(transparent)]
    Budget(#[from] crate::budget::BudgetError),

    /// A library move that was refused before it started, or whose copy did not check out.
    #[error(transparent)]
    Move(#[from] crate::MoveError),
}

impl From<crate::filelock::LockError> for Error {
    fn from(e: crate::filelock::LockError) -> Self {
        match e {
            crate::filelock::LockError::Io { path, source } => Error::Io { path, source },
            crate::filelock::LockError::Refused(m) => Error::Unsupported(m),
        }
    }
}

impl Error {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Error::Io { path: path.into(), source }
    }
}

/// Errors reach the UI as their display text.
impl Serialize for Error {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl plinth_core::msg::HasCode for Error {
    /// The code and parameters the UI shows. A disk-full or permission failure is told apart from other I/O errors.
    fn coded(&self) -> Coded {
        match self {
            Error::Io { path, source } => plinth_core::msg::io_coded(path, source),
            Error::Core(c) => c.coded(),
            Error::Json { path, source } => Coded::new(C::JsonUnreadable).path("path", path).with("detail", source.to_string()),
            Error::InvalidRequest(m) => Coded::new(C::InvalidRequest).with("detail", m.clone()),
            Error::ImportInsideLibrary => Coded::new(C::LibImportInside),
            Error::ImportTooBig { path, files } => Coded::new(C::ImportTooBig).path("path", path).with("files", *files),
            Error::Unsupported(m) => Coded::new(C::Unsupported).with("detail", m.clone()),
            Error::AdapterFile { path } => Coded::new(C::AdapterFile).path("path", path),
            Error::ImportConflict { id, from, files, .. } => {
                Coded::new(C::ImportConflict).with("id", id.clone()).path("source", from).with("files", *files)
            }
            Error::ImportConflictLegacy { id, files, .. } => Coded::new(C::ImportConflictLegacy).with("id", id.clone()).with("files", *files),
            Error::ModelNotFound(m) => Coded::new(C::ModelNotFound).with("id", m.clone()),
            Error::ModelInUse(p) => Coded::new(C::LibRemoveRunning).with("path", p.clone()),
            Error::RecycleFailed { path, reason } => Coded::new(C::LibRecycleFailed).path("path", path).with("reason", reason.clone()),
            Error::Settings(m) => Coded::new(C::SettingsInvalid).with("detail", m.clone()),
            Error::SettingsNotSaved(m) => Coded::new(C::SettingsNotSaved).with("detail", m.clone()),
            Error::RemoteRevokeUnwritten(_) => Coded::new(C::RemoteRevokeUnwritten),
            Error::InsufficientSpace { dir, needed, available } => {
                Coded::new(C::DiskSpaceLow).path("dir", dir).with("needed", *needed).with("available", *available)
            }
            Error::HashMismatch { expected, actual, quarantined, origin } => {
                let mut c = Coded::new(C::DownloadHashMismatch)
                    .with("expected", expected.clone())
                    .with("actual", actual.clone())
                    .path("quarantined", quarantined);
                if let Some(s) = origin {
                    c = c.with("source", s.clone());
                }
                c
            }
            Error::SizeMismatch { expected, actual } => Coded::new(C::DownloadSizeMismatch).with("expected", *expected).with("actual", *actual),
            Error::AllEndpointsFailed { attempts } => Coded::new(C::AllEndpointsFailed)
                .with("attempts", attempts.join("; "))
                .with("last", attempts.last().cloned().unwrap_or_default()),
            Error::RemoteChanged(m) => Coded::new(C::RemoteChanged).with("detail", m.clone()),
            Error::Internal(m) => Coded::new(C::InternalError).with("detail", m.clone()),
            Error::Cancelled => Coded::new(C::DownloadCancelled),
            Error::Http(m) => Coded::new(C::HttpError).with("detail", m.clone()),
            Error::Budget(b) => b.coded(),
            Error::Move(m) => m.coded(),
        }
    }
}

pub(crate) trait IoContext<T> {
    fn at(self, path: impl Into<PathBuf>) -> Result<T>;
}

impl<T> IoContext<T> for std::io::Result<T> {
    fn at(self, path: impl Into<PathBuf>) -> Result<T> {
        self.map_err(|source| Error::io(path, source))
    }
}

#[cfg(test)]
mod code_tests {
    use super::*;
    use plinth_core::msg::HasCode;
    use std::path::PathBuf;

    #[test]
    fn every_variant_gives_a_complete_message() {
        let p = PathBuf::from("D:\\lib");
        let s = || "x".to_string();
        let full = std::io::Error::from_raw_os_error(112);
        let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let all = vec![
            (Error::Io { path: p.clone(), source: std::io::Error::other("x") }, C::IoError),
            (Error::Io { path: p.clone(), source: full }, C::DiskFull),
            (Error::Io { path: p.clone(), source: denied }, C::PermissionDenied),
            (Error::Json { path: p.clone(), source: serde_json::from_str::<u8>("x").unwrap_err() }, C::JsonUnreadable),
            (Error::InvalidRequest(s()), C::InvalidRequest),
            (Error::ImportInsideLibrary, C::LibImportInside),
            (Error::AdapterFile { path: p.clone() }, C::AdapterFile),
            (Error::ImportConflict { id: s(), from: p.clone(), files: 2, picked: p.clone() }, C::ImportConflict),
            (Error::ImportConflictLegacy { id: s(), files: 2, picked: p.clone() }, C::ImportConflictLegacy),
            (Error::Settings(s()), C::SettingsInvalid),
            (Error::SettingsNotSaved(s()), C::SettingsNotSaved),
            (Error::RemoteRevokeUnwritten(s()), C::RemoteRevokeUnwritten),
            (Error::InsufficientSpace { dir: p.clone(), needed: 2, available: 1 }, C::DiskSpaceLow),
            (Error::HashMismatch { expected: s(), actual: s(), quarantined: p.clone(), origin: Some(s()) }, C::DownloadHashMismatch),
            (Error::SizeMismatch { expected: 2, actual: 1 }, C::DownloadSizeMismatch),
            (Error::AllEndpointsFailed { attempts: vec![s()] }, C::AllEndpointsFailed),
            (Error::RemoteChanged(s()), C::RemoteChanged),
            (Error::Internal(s()), C::InternalError),
            (Error::Cancelled, C::DownloadCancelled),
            (Error::Http(s()), C::HttpError),
            (Error::Budget(crate::budget::BudgetError::BadValue { value: s() }), C::BudgetBadValue),
            (Error::Budget(crate::budget::BudgetError::Exceeded { what: s(), needed: 2, used: 1, limit: 3, remaining: 1, ledger: s() }), C::BudgetExceeded),
            (Error::Budget(crate::budget::BudgetError::Overrun { what: s(), used: 1, limit: 3, ledger: s() }), C::BudgetOverrun),
            (Error::Budget(crate::budget::BudgetError::Ledger { path: s(), reason: s() }), C::BudgetLedger),
            (Error::Move(crate::MoveError::SourceMissing { path: p.clone() }), C::LibMoveSourceMissing),
            (Error::Move(crate::MoveError::TargetNotEmpty { path: p.clone() }), C::LibMoveTargetNotEmpty),
            (Error::Move(crate::MoveError::Inside { from: p.clone(), to: p.clone() }), C::LibMoveInside),
            (Error::Move(crate::MoveError::VerifyFailed { path: p.clone() }), C::LibMoveVerifyFailed),
            (Error::Move(crate::MoveError::BadTarget { path: p.clone() }), C::LibMoveBadTarget),
            (Error::Move(crate::MoveError::Link { path: p.clone() }), C::LibMoveLink),
        ];
        for (e, code) in &all {
            let c = e.coded();
            assert_eq!(c.code, *code, "{e}");
            assert!(c.missing().is_empty(), "{e}: missing {:?}", c.missing());
            assert_eq!(c.params.len(), c.code.params().len(), "{e}");
        }
        // a store error keeps the store's own code
        assert_eq!(Error::Core(plinth_core::Error::BlobMissing { hash: s() }).coded().code, C::BlobMissing);
    }
}