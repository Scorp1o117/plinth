use std::path::PathBuf;

use plinth_core::msg::{Code, Coded};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("i/o error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("json error in {path}: {source}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("{path} is not a GGUF model file: {reason}")]
    NotGguf { path: PathBuf, reason: String },

    #[error(
        "this model is split into {expected} files but {missing} cannot be found next to the \
         first one; put every part in the same folder — or, when a download tool renamed a part \
         (for example {missing} saved as a copy with -2, (1) or copy at the end), rename it back to \
         its original name"
    )]
    ShardMissing { expected: u32, missing: String, renamed: String },

    #[error("no usable {engine} build is installed; install one first or point Plinth at an existing build")]
    NoBuild { engine: String },

    #[error("{0}")]
    Unsupported(String),

    #[error("download of {url} failed: {reason}")]
    Download { url: String, reason: String },

    #[error("sha256 mismatch for {path}: expected {expected}, got {actual}")]
    HashMismatch {
        path: PathBuf,
        expected: String,
        actual: String,
    },

    #[error("unpacking {archive} failed: {reason}")]
    Archive { archive: PathBuf, reason: String },

    #[error("an engine instance is already running ({id}); stop it first")]
    AlreadyRunning { id: String },

    #[error("the engine did not start: {reason}\n--- last log lines ---\n{log_tail}")]
    StartFailed { reason: String, log_tail: String },

    #[error("cancelled")]
    Cancelled,

    #[error("no engine instance is running")]
    NotRunning,

    #[error("gateway: {0}")]
    Gateway(String),

    /// The disk budget (`PLINTH_MAX_NEW_BYTES`, see `plinth_runtime::budget`) refused or stopped a step.
    #[error(transparent)]
    Budget(#[from] plinth_runtime::budget::BudgetError),

    /// A start that was refused before anything was touched, with its own message code and the parameters of
    /// that code (another model is running, the estimate or the free-memory reading is missing, not enough
    /// memory). `message` is English, for logs and API clients.
    #[error("{message}")]
    Refused { code: Code, message: String, params: serde_json::Map<String, serde_json::Value> },

    /// An in-place MTP upgrade failed and its rollback could not finish: the file is half patched, the journal that holds its
    /// original bytes is kept, and the file must not be used until it is restored.
    #[error(
        "{path} needs recovery: {reason} The journal at {journal} is kept; restore it from the model's MTP notice before the file is used."
    )]
    NeedsRecovery { path: PathBuf, journal: PathBuf, reason: String },
}

impl From<plinth_runtime::filelock::LockError> for Error {
    fn from(e: plinth_runtime::filelock::LockError) -> Self {
        match e {
            plinth_runtime::filelock::LockError::Io { path, source } => Error::Io { path, source },
            plinth_runtime::filelock::LockError::Refused(m) => Error::Unsupported(m),
        }
    }
}

impl Error {
    /// 409: a start that must not replace the running model found one.
    pub fn another_model_running(alias: &str) -> Self {
        let mut params = serde_json::Map::new();
        params.insert("model".into(), alias.into());
        Error::Refused { code: Code::AnotherModelRunning, message: format!("{alias} is running. Plinth does not unload a model to make room for another; stop it first."), params }
    }

    /// A refusal with this code; `params` must be the parameters the code declares.
    pub fn refused(code: Code, message: impl Into<String>, params: serde_json::Map<String, serde_json::Value>) -> Self {
        Error::Refused { code, message: message.into(), params }
    }
}

/// Basalt's refusal of a pack that an older Basalt made (`the layer count is not whole groups of 4`). It can come as the engine's
/// first answer or in its log, so both are looked at.
pub fn is_old_pack_refusal(text: &str) -> bool {
    text.to_lowercase().contains("layer count is not whole groups of 4")
}

/// What a failed start was, from the engine's last log lines. The text matches are llama.cpp's own words.
/// Returns the code and the last meaningful log line (a `[...]` line is Plinth's own).
pub fn classify_start_failure(log_tail: &str) -> (Code, String) {
    let low = log_tail.to_lowercase();
    let last = log_tail.lines().rev().find(|l| !l.trim().is_empty() && !l.starts_with('[')).unwrap_or("").trim().to_string();
    let code = if low.contains("out of memory") || low.contains("cudamalloc failed") || low.contains("failed to allocate") || low.contains("insufficient memory") {
        Code::StartOutOfMemory
    } else if low.contains("address already in use") || low.contains("only one usage of each socket") || (low.contains("bind") && low.contains("failed")) {
        Code::StartPortInUse
    } else if low.contains("unknown model architecture") {
        Code::StartUnknownArch
    } else if low.contains("failed to load model") || low.contains("invalid magic") || low.contains("unexpected end") {
        Code::StartModelUnreadable
    } else {
        Code::StartFailed
    };
    (code, last)
}

impl plinth_core::msg::HasCode for Error {
    fn coded(&self) -> Coded {
        match self {
            Error::Io { path, source } => plinth_core::msg::io_coded(path, source),
            Error::Json { path, source } => Coded::new(Code::JsonUnreadable).path("path", path).with("detail", source.to_string()),
            Error::NotGguf { path, reason } => Coded::new(Code::NotGguf).path("path", path).with("reason", reason.clone()),
            Error::ShardMissing { expected, missing, renamed } => Coded::new(Code::ShardMissing).with("expected", *expected).with("missing", missing.clone()).with("renamed", renamed.clone()),
            Error::NoBuild { engine } => Coded::new(Code::NoBuild).with("engine", engine.clone()),
            Error::Unsupported(m) => Coded::new(Code::Unsupported).with("detail", m.clone()),
            Error::Download { url, reason } => Coded::new(Code::EngineDownloadFailed).with("url", url.clone()).with("reason", reason.clone()),
            Error::HashMismatch { path, expected, actual } => {
                Coded::new(Code::EngineHashMismatch).path("path", path).with("expected", expected.clone()).with("actual", actual.clone())
            }
            Error::Archive { archive, reason } => Coded::new(Code::ArchiveUnreadable).path("archive", archive).with("reason", reason.clone()),
            Error::AlreadyRunning { id } => Coded::new(Code::AlreadyRunning).with("id", id.clone()),
            Error::StartFailed { reason, log_tail } => {
                if is_old_pack_refusal(reason) || is_old_pack_refusal(log_tail) {
                    return Coded::new(Code::StartPackTooOld);
                }
                let (code, last) = classify_start_failure(log_tail);
                match code {
                    Code::StartFailed => Coded::new(code).with("reason", reason.clone()).with("detail", last),
                    c => Coded::new(c).with("detail", last),
                }
            }
            Error::Cancelled => Coded::new(Code::StepCancelled),
            Error::NotRunning => Coded::new(Code::NotRunning),
            Error::Gateway(m) => Coded::new(Code::GatewayFailed).with("detail", m.clone()),
            Error::Budget(b) => b.coded(),
            Error::Refused { code, params, .. } => Coded { code: *code, params: params.clone() },
            Error::NeedsRecovery { path, journal, reason } => Coded::new(Code::Unsupported).with(
                "detail",
                format!(
                    "{} needs recovery: {reason} The journal at {} is kept; restore it from the model's MTP notice before the file is used.",
                    path.display(),
                    journal.display()
                ),
            ),
        }
    }
}

pub(crate) trait IoContext<T> {
    fn at(self, path: impl Into<PathBuf>) -> Result<T>;
}

impl<T> IoContext<T> for std::io::Result<T> {
    fn at(self, path: impl Into<PathBuf>) -> Result<T> {
        self.map_err(|source| Error::Io {
            path: path.into(),
            source,
        })
    }
}

#[cfg(test)]
mod code_tests {
    use super::*;
    use plinth_core::msg::HasCode;

    fn start_failed(tail: &str) -> Coded {
        Error::StartFailed { reason: "exited".into(), log_tail: tail.into() }.coded()
    }

    #[test]
    fn basalts_refusal_of_a_pack_an_older_basalt_made_is_its_own_code_without_the_engines_words() {
        // it arrives as the engine's first answer (the reason) or in its log
        let first = Error::StartFailed {
            reason: r#"the engine refused its first request (HTTP 503): {"error": {"type": "server_error", "message": "D:\\p\\a.basalt: the layer count is not whole groups of 4; the next request restarts it"}}"#.into(),
            log_tail: String::new(),
        }
        .coded();
        assert_eq!(first.code, Code::StartPackTooOld);
        assert!(first.params.is_empty() && first.missing().is_empty());
        assert_eq!(start_failed("basalt: error: x.basalt: the layer count is not whole groups of 4").code, Code::StartPackTooOld);
        assert_eq!(start_failed("something odd").code, Code::StartFailed);
    }

    #[test]
    fn out_of_memory_is_told_apart_from_the_log() {
        let c = start_failed("ggml_backend_cuda_buffer_type_alloc_buffer: allocating 20000 MiB failed\ncudaMalloc failed: out of memory");
        assert_eq!(c.code, Code::StartOutOfMemory);
        assert_eq!(c.params["detail"], "cudaMalloc failed: out of memory");
    }

    #[test]
    fn the_other_start_failures_have_their_own_codes() {
        assert_eq!(start_failed("bind: address already in use").code, Code::StartPortInUse);
        assert_eq!(start_failed("llama_model_load: error loading model: unknown model architecture: 'foo'").code, Code::StartUnknownArch);
        assert_eq!(start_failed("gguf_init_from_file: invalid magic characters").code, Code::StartModelUnreadable);
        let c = start_failed("something odd\n[plinth] exited");
        assert_eq!((c.code, c.params["reason"].as_str(), c.params["detail"].as_str()), (Code::StartFailed, Some("exited"), Some("something odd")));
    }

    #[test]
    fn every_variant_gives_a_complete_message() {
        let p = PathBuf::from("D:\\lib");
        let s = || "x".to_string();
        let all = vec![
            Error::Io { path: p.clone(), source: std::io::Error::other("x") },
            Error::Json { path: p.clone(), source: serde_json::from_str::<u8>("x").unwrap_err() },
            Error::NotGguf { path: p.clone(), reason: s() },
            Error::ShardMissing { expected: 2, missing: s(), renamed: String::new() },
            Error::NoBuild { engine: s() },
            Error::Unsupported(s()),
            Error::Download { url: s(), reason: s() },
            Error::HashMismatch { path: p.clone(), expected: s(), actual: s() },
            Error::Archive { archive: p, reason: s() },
            Error::AlreadyRunning { id: s() },
            Error::StartFailed { reason: s(), log_tail: s() },
            Error::StartFailed { reason: s(), log_tail: "out of memory".into() },
            Error::Cancelled,
            Error::NotRunning,
            Error::Gateway(s()),
            Error::Budget(plinth_runtime::budget::BudgetError::BadValue { value: s() }),
            Error::another_model_running("alpha"),
        ];
        for e in &all {
            let c = e.coded();
            assert!(c.missing().is_empty(), "{e}: missing {:?}", c.missing());
            assert_eq!(c.params.len(), c.code.params().len(), "{e}");
        }
    }
}