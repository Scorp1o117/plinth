use std::path::{Path, PathBuf};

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

    /// A staging folder could not be moved to its final name while installing an engine. `operation` names the step,
    /// `from` and `to` are the source and destination, `os_error` is the OS error number of the last attempt (kept even
    /// when the bounded wait appended its explanation) and `source` keeps the OS error and that explanation.
    #[error("could not {operation} ({from} -> {to}): {source}")]
    InstallMove {
        operation: &'static str,
        from: PathBuf,
        to: PathBuf,
        os_error: Option<i32>,
        #[source]
        source: std::io::Error,
    },

    /// The existing destination could not be moved aside before the replacement, so it is still untouched at `path`.
    #[error("could not move the existing folder aside at {path}: {source}")]
    InstallMoveAside {
        path: PathBuf,
        os_error: Option<i32>,
        #[source]
        source: std::io::Error,
    },

    /// A file in an install staging folder could not be created, written or flushed while unpacking a downloaded archive.
    /// `operation` names the unpack step, `path` is the target file, `os_error` is the OS error number and `source` keeps
    /// the OS error (with the bounded-wait in-use explanation when a Windows refusal outlived the retries).
    #[error("could not write {path} while {operation}: {source}")]
    InstallWrite {
        operation: String,
        path: PathBuf,
        os_error: Option<i32>,
        #[source]
        source: std::io::Error,
    },

    /// A replacement parked the previous folder under `backup` but could neither publish the new folder nor move the
    /// previous one back. The backup is kept (never removed automatically) and the message tells the person where it is.
    #[error("could not put the new files in place at {destination}; the previous folder is kept at {backup} for recovery: {reason}")]
    InstallNeedsRecovery {
        operation: &'static str,
        destination: PathBuf,
        backup: PathBuf,
        os_error: Option<i32>,
        reason: String,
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

    /// One build in a scan is not complete enough to import (for example a Strata folder without its Python,
    /// control server or release file). Other builds in the same scan can still be imported.
    #[error("{0}")]
    ImportIncomplete(String),

    /// One build in a scan collides with a different package shape already installed for the same version and
    /// backend (for example the q4-lite and upstream Strata packages). The existing build is left untouched.
    #[error("{0}")]
    ImportConflict(String),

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
    StartFailed { reason: String, log_tail: String, run_dir: Option<PathBuf> },

    /// Windows' security policy refused the engine binary, which is not signed — not Plinth, not the model and not the build
    /// (issue #172): Smart App Control (on or in evaluation mode), WDAC or AppLocker applying an application control policy,
    /// or an antivirus that quarantined the download. `path` is the executable Windows would not create a process for;
    /// `detail` keeps Windows' own words for the log, never for the sentence a person reads.
    #[error(
        "Windows' security policy blocked {path}: {detail} The engine is an unsigned build, so this PC will \
         refuse it until the policy allows it (see the app's FAQ on Smart App Control)."
    )]
    AppControlBlocked { path: PathBuf, detail: String },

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
    /// A start whose process could not be created. A refusal by Windows' security policy (Smart App Control, WDAC, AppLocker,
    /// an antivirus that quarantined the download) is its own error ([`Error::AppControlBlocked`]): the person is told that
    /// their policy blocked an unsigned engine and what to do, not handed `os error 4551`. Every other failure stays the start
    /// failure it was.
    pub fn start_spawn(command: &Path, run_dir: &Path, source: std::io::Error) -> Error {
        if crate::appcontrol::is_policy_block(&source) {
            return Error::AppControlBlocked { path: command.to_path_buf(), detail: source.to_string() };
        }
        Error::StartFailed {
            reason: format!("could not start {}: {source}", command.display()),
            log_tail: String::new(),
            run_dir: Some(run_dir.to_path_buf()),
        }
    }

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

// This Strata refusal is an error even though the engine does not print an `error:` marker.
pub(crate) fn is_strata_serve_refusal(line: &str) -> bool {
    line.trim().starts_with("strata serve: needs --spec T and --prefill CHUNK")
}

/// The last line an engine itself called an error (`error: ...`, `basalt: error: ...`, `[error] ...`), trimmed.
/// A start failure that only carries the generic line (an HTTP status, `the engine did not become ready`, ...)
/// hides the line the engine actually wrote before it exited; the owner of the 16 GB Basalt run
/// (`error: --resident-budget-gib 3.1 too high: 9.0 GiB free, 7.6 GiB reserve, ...; max 1.3`) saw only
/// "the engine refused its first request (HTTP 503)". Lines inside the ``[stderr.log]``/``[stdout.log]``
/// section headers [`crate::supervisor::log_tail`] writes are skipped, as are blank lines.
pub fn last_engine_error_line(log_tail: &str) -> Option<String> {
    log_tail.lines().rev().find_map(|l| {
        let t = l.trim();
        if t.is_empty() || (t.starts_with('[') && t.ends_with(']')) {
            return None;
        }
        if is_strata_serve_refusal(t) {
            return Some(t.to_owned());
        }
        let low = t.to_lowercase();
        // `error:` at the start, or after a `word:`/`word ` prefix the engine puts in front of it
        // (`basalt: error:`, `basalt generate: error:`, `2026-.. error:`). `terrorist:`/`errors:`
        // style words must not match, so only a word boundary before `error` counts.
        let at = low.find("error:")?;
        let before_ok = at == 0 || low[..at].ends_with(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        if before_ok {
            // keep the engine's own casing and the whole line: it is evidence, not a translation
            Some(t.to_string())
        } else {
            None
        }
    })
}

/// The last line worth showing a person from an engine log: its own `error:` line when it wrote one,
/// else the last meaningful line. Section headers (`[stderr.log]`) are Plinth's own, not the engine's.
pub fn last_engine_line(log_tail: &str) -> Option<String> {
    last_engine_error_line(log_tail).or_else(|| {
        log_tail.lines().rev().find(|l| {
            let t = l.trim();
            !t.is_empty() && !t.starts_with('[')
        }).map(|l| l.trim().to_string())
    })
}

/// Enriches a failed start with the run folder and, when the log tail has none yet, the engine's own
/// last lines: the folder is where `stdout.log`/`stderr.log` (and `basalt_config.json`) of this
/// attempt live, which is the first thing a person is asked to send back. A tail that already holds
/// log lines is left as it is.
pub fn enrich_start_failure(mut e: Error, run_dir: &Path, log_tail: &str) -> Error {
    if let Error::StartFailed { log_tail: tail, run_dir: slot, .. } = &mut e {
        if tail.trim().is_empty() && !log_tail.trim().is_empty() {
            *tail = log_tail.to_string();
        }
        if slot.is_none() {
            *slot = Some(run_dir.to_path_buf());
        }
    }
    e
}

/// What a failed start was, from the engine's last log lines. The text matches are llama.cpp's own words.
/// Returns the code and the last meaningful log line (a `[...]` line is Plinth's own); an `error:` line the
/// engine wrote wins over whatever came after it, because trailing chatter (a shutdown notice, a retry
/// hint) must not bury the cause.
pub fn classify_start_failure(log_tail: &str) -> (Code, String) {
    let low = log_tail.to_lowercase();
    let last = last_engine_line(log_tail).unwrap_or_default();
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
            Error::InstallMove { operation, to, os_error, source, .. } => Coded::new(Code::EngineInstallMoveFailed)
                .path("path", to)
                .with("operation", *operation)
                .with("os_error", os_error.map(|n| n.to_string()).unwrap_or_default())
                .with("detail", source.to_string()),
            Error::InstallMoveAside { path, os_error, source } => Coded::new(Code::EngineInstallMoveFailed)
                .path("path", path)
                .with("operation", "move the existing folder aside for replacement")
                .with("os_error", os_error.map(|n| n.to_string()).unwrap_or_default())
                .with("detail", source.to_string()),
            Error::InstallWrite { operation, path, os_error, source } => Coded::new(Code::EngineInstallWriteFailed)
                .path("path", path)
                .with("operation", operation.clone())
                .with("os_error", os_error.map(|n| n.to_string()).unwrap_or_default())
                .with("detail", source.to_string()),
            Error::InstallNeedsRecovery { operation, destination, backup, os_error, reason } => Coded::new(Code::EngineInstallMoveFailed)
                .path("path", destination)
                .with("operation", *operation)
                .with("os_error", os_error.map(|n| n.to_string()).unwrap_or_default())
                .with("detail", format!("{reason} The previous folder is kept at {} for recovery.", backup.display())),
            Error::Json { path, source } => Coded::new(Code::JsonUnreadable).path("path", path).with("detail", source.to_string()),
            Error::NotGguf { path, reason } => Coded::new(Code::NotGguf).path("path", path).with("reason", reason.clone()),
            Error::ShardMissing { expected, missing, renamed } => Coded::new(Code::ShardMissing).with("expected", *expected).with("missing", missing.clone()).with("renamed", renamed.clone()).with("ple_reason", ""),
            Error::NoBuild { engine } => Coded::new(Code::NoBuild).with("engine", engine.clone()),
            Error::Unsupported(m) => Coded::new(Code::Unsupported).with("detail", m.clone()),
            Error::ImportIncomplete(m) | Error::ImportConflict(m) => Coded::new(Code::Unsupported).with("detail", m.clone()),
            Error::Download { url, reason } => Coded::new(Code::EngineDownloadFailed).with("url", url.clone()).with("reason", reason.clone()),
            Error::HashMismatch { path, expected, actual } => {
                Coded::new(Code::EngineHashMismatch).path("path", path).with("expected", expected.clone()).with("actual", actual.clone())
            }
            Error::Archive { archive, reason } => Coded::new(Code::ArchiveUnreadable).path("archive", archive).with("reason", reason.clone()),
            Error::AlreadyRunning { id } => Coded::new(Code::AlreadyRunning).with("id", id.clone()),
            Error::AppControlBlocked { path, .. } => Coded::new(Code::StartBlockedByAppControl).path("path", path),
            Error::StartFailed { reason, log_tail, run_dir } => {
                if is_old_pack_refusal(reason) || is_old_pack_refusal(log_tail) {
                    return Coded::new(Code::StartPackTooOld);
                }
                let (code, last) = classify_start_failure(log_tail);
                // The engine's own error line is the cause, not Plinth's generic one: when the log has
                // one, it leads, and the generic reason ("refused its first request (HTTP 503)") follows
                // it, so neither is lost. The run folder names the log the line came from.
                // `engine_error`/`run_dir` are declared on the code so the catalogs may read them;
                // they are always present (empty when the engine wrote no error line / no run
                // folder is known), and the templates' `none` branch is what an empty value picks.
                // `detail` on the non-StartFailed codes is not declared there, so they carry
                // `engine_error`/`run_dir` only when they name something: those codes' templates
                // do not read them, and an undeclared parameter would be a lie about the shape.
                let mut c = match code {
                    Code::StartFailed => Coded::new(code).with("reason", reason.clone()).with("detail", last.clone()),
                    c => Coded::new(c).with("detail", last.clone()),
                };
                if code == Code::StartFailed {
                    let engine_error = last_engine_error_line(log_tail).filter(|line| !reason.contains(line.as_str())).unwrap_or_default();
                    c.params.insert("engine_error".into(), serde_json::Value::String(engine_error));
                    c.params.insert("run_dir".into(), serde_json::Value::String(run_dir.as_ref().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default()));
                } else {
                    if let Some(line) = last_engine_error_line(log_tail) {
                        c.params.insert("engine_error".to_string(), serde_json::Value::String(line));
                    }
                    if let Some(dir) = run_dir {
                        c.params.insert("run_dir".to_string(), serde_json::Value::String(dir.to_string_lossy().into_owned()));
                    }
                }
                c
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
        Error::StartFailed { reason: "exited".into(), log_tail: tail.into(), run_dir: None }.coded()
    }

    #[test]
    fn basalts_refusal_of_a_pack_an_older_basalt_made_is_its_own_code_without_the_engines_words() {
        // it arrives as the engine's first answer (the reason) or in its log
        let first = Error::StartFailed {
            reason: r#"the engine refused its first request (HTTP 503): {"error": {"type": "server_error", "message": "D:\\p\\a.basalt: the layer count is not whole groups of 4; the next request restarts it"}}"#.into(),
            log_tail: String::new(),
            run_dir: None,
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
    fn a_policy_blocked_engine_is_its_own_error_and_an_ordinary_spawn_failure_is_not() {
        // issue #172: CreateProcess refused the unsigned engine with ERROR_APPLICATION_CONTROL_POLICY_BLOCKED (4551)
        let exe = PathBuf::from(r"D:\Plinth\engines\llama_cpp\b12971-cuda13\llama-server.exe");
        let run = PathBuf::from(r"D:\Plinth\runs\20261211-032555-llama_cpp");
        let e = Error::start_spawn(&exe, &run, std::io::Error::from_raw_os_error(4551));
        let c = e.coded();
        assert_eq!(c.code, Code::StartBlockedByAppControl);
        assert_eq!(c.params["path"], exe.to_string_lossy().to_string());
        assert!(c.missing().is_empty(), "missing {:?}", c.missing());
        // the sentence a person reads names the policy and what to do, and is not the numeric code
        let en = c.english();
        assert!(en.contains("security policy") && en.contains("unsigned"), "{en}");
        assert!(!en.contains("os error"), "the number is for the log, not for the page: {en}");
        // Windows' own words stay in the text the log and the issue report carry
        assert!(e.to_string().contains(&exe.to_string_lossy().to_string()), "{e}");
        // a start that failed for any other reason is still the generic start failure, with its run folder
        let e = Error::start_spawn(&exe, &run, std::io::Error::from_raw_os_error(2));
        match &e {
            Error::StartFailed { reason, run_dir, log_tail } => {
                assert!(reason.contains("could not start") && reason.contains(&exe.to_string_lossy().to_string()), "{reason}");
                assert!(log_tail.is_empty());
                assert_eq!(run_dir.as_deref(), Some(run.as_path()));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(e.coded().code, Code::StartFailed);
        // and a policy refusal that only survives as text (a log line) is recognised the same way
        let e = Error::start_spawn(&exe, &run, std::io::Error::other("应用程序控制策略已阻止此文件。 (os error 4551)"));
        assert_eq!(e.coded().code, Code::StartBlockedByAppControl);
    }

    #[test]
    fn a_failed_engine_move_keeps_its_code_path_operation_and_original_error() {
        // issue #361: Windows refuses the final folder move with access denied (5) while another program holds a
        // file in the staging folder; that must not be reported as "No permission to write here, try a folder of
        // your own". The code, destination path, operation and original OS error stay in the message.
        let from = PathBuf::from(r"D:\lib\engines\polystrata\.installing");
        let to = PathBuf::from(r"D:\lib\engines\polystrata\0.1.66-cuda13");
        let e = Error::InstallMove {
            operation: "move the engine build into place",
            from: from.clone(),
            to: to.clone(),
            os_error: Some(5),
            source: std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Access is denied. (os error 5). Another program still has files in it open; try again in a moment",
            ),
        };
        let c = e.coded();
        assert_eq!(c.code, Code::EngineInstallMoveFailed);
        assert_eq!(c.params["path"], to.to_string_lossy().to_string());
        assert_eq!(c.params["operation"], "move the engine build into place");
        assert_eq!(c.params["os_error"], "5");
        let detail = c.params["detail"].as_str().unwrap();
        assert!(detail.contains("os error 5") && detail.contains("Another program still has files in it open"), "{detail}");
        let en = c.english();
        assert!(en.contains("Could not put the engine files in place") && en.contains(&to.to_string_lossy().to_string()), "{en}");
        assert!(en.contains("Another program still has files in it open"), "{en}");
        assert!(!en.contains("No permission to write here") && !en.contains("folder of your own"), "{en}");
        assert!(e.to_string().contains(&from.to_string_lossy().to_string()) && e.to_string().contains("os error 5"), "{e}");
        assert!(c.missing().is_empty(), "{:?}", c.missing());
    }

    #[test]
    fn every_variant_gives_a_complete_message() {
        let p = PathBuf::from("D:\\lib");
        let s = || "x".to_string();
        let all = vec![
            Error::Io { path: p.clone(), source: std::io::Error::other("x") },
            Error::InstallMove {
                operation: "move the engine build into place",
                from: p.clone(),
                to: p.clone(),
                os_error: Some(5),
                source: std::io::Error::new(std::io::ErrorKind::PermissionDenied, "Access is denied. (os error 5). Another program still has files in it open"),
            },
            Error::InstallMoveAside {
                path: p.clone(),
                os_error: Some(5),
                source: std::io::Error::new(std::io::ErrorKind::PermissionDenied, "Access is denied. (os error 5). Another program still has files in it open"),
            },
            Error::InstallNeedsRecovery {
                operation: "move the engine build into place",
                destination: p.clone(),
                backup: p.join("0.1.66-cuda13.replaced-1-0"),
                os_error: Some(183),
                reason: s(),
            },
            Error::Json { path: p.clone(), source: serde_json::from_str::<u8>("x").unwrap_err() },
            Error::NotGguf { path: p.clone(), reason: s() },
            Error::ShardMissing { expected: 2, missing: s(), renamed: String::new() },
            Error::NoBuild { engine: s() },
            Error::Unsupported(s()),
            Error::ImportIncomplete(s()),
            Error::ImportConflict(s()),
            Error::Download { url: s(), reason: s() },
            Error::HashMismatch { path: p.clone(), expected: s(), actual: s() },
            Error::Archive { archive: p.clone(), reason: s() },
            Error::AlreadyRunning { id: s() },
            Error::StartFailed { reason: s(), log_tail: s(), run_dir: None },
            Error::StartFailed { reason: s(), log_tail: "out of memory".into(), run_dir: Some(p.clone()) },
            Error::AppControlBlocked { path: p.clone(), detail: s() },
            Error::Cancelled,
            Error::NotRunning,
            Error::Gateway(s()),
            Error::Budget(plinth_runtime::budget::BudgetError::BadValue { value: s() }),
            Error::another_model_running("alpha"),
        ];
        for e in &all {
            let c = e.coded();
            assert!(c.missing().is_empty(), "{e}: missing {:?}", c.missing());
            // evidence params beyond a code's declaration (`engine_error`/`run_dir` on the
            // classified codes, whose templates do not read them) are the only extras allowed
            let extra = c.params.keys().filter(|k| !c.code.params().contains(&k.as_str())).collect::<Vec<_>>();
            assert!(extra.iter().all(|k| **k == "run_dir" || **k == "engine_error"), "{e}: unexpected extra params {extra:?}");
            assert_eq!(c.params.len(), c.code.params().len() + extra.len(), "{e}");
        }
    }

    #[test]
    fn the_engines_own_error_line_is_found_in_its_log_tail() {
        // the owner's 16 GB run: the engine wrote this line to its log and exited; the HTTP 503 Plinth
        // showed named none of it
        let tail = "[stderr.log]\nbasalt generate: expert cache auto: 8.25 GiB free -> 3200 slots\nerror: --resident-budget-gib 3.1 too high: 9.0 GiB free, 7.6 GiB reserve, file cache and the driver's page tracking; max 1.3\n[stdout.log]\n";
        assert_eq!(last_engine_error_line(tail).as_deref(), Some("error: --resident-budget-gib 3.1 too high: 9.0 GiB free, 7.6 GiB reserve, file cache and the driver's page tracking; max 1.3"));
        // a prefix is kept whole, and only the last such line
        assert_eq!(last_engine_error_line("basalt: error: first\nnoise\nbasalt generate: error: second").as_deref(), Some("basalt generate: error: second"));
        // no error line: nothing is invented
        assert_eq!(last_engine_error_line("loading model\nready"), None);
        assert_eq!(last_engine_error_line(""), None);
    }

    #[test]
    fn a_start_failure_carries_the_engines_error_line_and_its_run_folder() {
        let run = PathBuf::from(r"D:\Plinth\runs\20261209-224040-basalt");
        let e = Error::StartFailed {
            reason: "the engine refused its first request (HTTP 503): server_error".into(),
            log_tail: "[stderr.log]\nerror: --resident-budget-gib 3.1 too high: 9.0 GiB free, 7.6 GiB reserve, file cache and the driver's page tracking; max 1.3\n".into(),
            run_dir: Some(run.clone()),
        };
        let c = e.coded();
        assert_eq!(c.code, Code::StartFailed);
        assert_eq!(c.params["engine_error"], "error: --resident-budget-gib 3.1 too high: 9.0 GiB free, 7.6 GiB reserve, file cache and the driver's page tracking; max 1.3");
        assert_eq!(c.params["run_dir"], run.to_string_lossy().to_string());
        assert!(c.params["reason"].as_str().unwrap().contains("503"), "the generic reason is kept below the engine's: {c:?}");
        // and it reaches the English sentence a log reader sees
        assert!(c.english().contains("--resident-budget-gib 3.1 too high"), "{}", c.english());
        assert!(e.to_string().contains("--resident-budget-gib 3.1 too high"), "{e}");
    }

    #[test]
    fn enrich_fills_an_empty_log_tail_and_the_run_folder_once() {
        let dir = PathBuf::from("D:\\runs\\x");
        let e = Error::StartFailed { reason: "the engine refused its first request (HTTP 503)".into(), log_tail: String::new(), run_dir: None };
        let e = enrich_start_failure(e, &dir, "[stderr.log]\nerror: nope\n");
        match &e {
            Error::StartFailed { log_tail, run_dir, .. } => {
                assert_eq!(log_tail, "[stderr.log]\nerror: nope\n");
                assert_eq!(run_dir.as_deref(), Some(dir.as_path()));
            }
            other => panic!("{other:?}"),
        }
        // a tail already carrying the engine's lines is never overwritten
        let e = Error::StartFailed { reason: "r".into(), log_tail: "already here".into(), run_dir: None };
        let e = enrich_start_failure(e, &dir, "error: other");
        match &e {
            Error::StartFailed { log_tail, .. } => assert_eq!(log_tail, "already here"),
            other => panic!("{other:?}"),
        }
    }
}
