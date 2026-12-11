//! What every command shares for scripts and agents: the `--json` mode, JSON lines for events, the error
//! object, the exit code table and the guard report that `--dry-run` prints.
//!
//! * `--json` is one global flag (also `PLINTH_JSON=1`). A command that prints a result prints exactly one
//!   JSON object on stdout whose top level has `"schema": 1`. A command that stays up (`run`, `serve`, `gateway`,
//!   `metrics live`, `quickstart`) prints one JSON object per line instead, each with an `"event"` name.
//! * With `--json` everything on stderr is JSON lines too: `{"event":"progress"|"note",...}` while the
//!   command works and, last, `{"schema":1,"error":{"code","params","message"}}` when it failed.
//! * Exit codes are the table in [`EXIT_TABLE`]; a number never has two meanings.

use std::error::Error as StdError;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use plinth_core::msg::{Code, Coded, HasCode};
use serde_json::{json, Map, Value};

pub const SCHEMA: u64 = 1;

/// Exit codes of every command. Documented in `plinth --help` and `docs/cli-for-agents.md`.
pub mod exit {
    /// Done.
    pub const OK: u8 = 0;
    /// The command failed (or ran and one of its items failed).
    pub const ERROR: u8 = 1;
    /// A check ran and the answer is no: stale stamp, corrupt blob, model does not fit, a source or a guard refuses.
    pub const CHECK_FAILED: u8 = 2;
    /// What was asked for is not there: no stamp, no such model, nothing answers at that address.
    pub const MISSING: u8 = 3;
    /// Refused because an engine or model is running or loading.
    pub const BUSY: u8 = 4;
    /// Stopped on request (Ctrl+C, `--cancel-after`) before the work was finished.
    pub const CANCELLED: u8 = 5;
    /// An engine update failed; the old build is still the active one.
    pub const UPDATE_FAILED: u8 = 6;
    /// The command line was not understood (unknown flag, missing argument, bad value).
    pub const USAGE: u8 = 64;
}

/// The table printed by `plinth --help`.
pub const EXIT_TABLE: &str = "\
Exit codes (the same for every command):
   0  done
   1  error: the command failed; with --json the reason is on stderr
   2  a check ran and said no: stale stamp, corrupt blob, model does not fit, a source or a size guard refuses
   3  missing: no stamp, no such model/file/repository, nothing answers at that address
   4  refused because an engine or model is running or loading
   5  cancelled (Ctrl+C or --cancel-after) before the work finished
   6  engine update failed; the old build is still active
  64  usage error: unknown flag, missing argument, bad value";

static JSON: AtomicBool = AtomicBool::new(false);

/// Whether `--json` (or `PLINTH_JSON=1`) is on.
pub fn json() -> bool {
    JSON.load(Ordering::Relaxed)
}

pub fn set_json(on: bool) {
    JSON.store(on, Ordering::Relaxed);
}

/// `v` as it goes to stdout: an object gets `"schema": 1` unless it already carries a `schema` of its own
/// (the `hub probe` report is schema 2).
pub fn with_schema(mut v: Value) -> Value {
    match &mut v {
        Value::Object(m) => {
            m.entry("schema").or_insert(json!(SCHEMA));
            add_library_used(m);
            v
        }
        other => json!({ "schema": SCHEMA, "value": other.take() }),
    }
}

/// The library a command ended up using (`--library`, `PLINTH_LIBRARY`, or the desktop app's library from the shared settings).
static LIBRARY_USED: std::sync::Mutex<Option<Value>> = std::sync::Mutex::new(None);

/// Remembers the library of this run; `--json` results and the `ready` event then carry `"library_used": {"path", "source"}`
/// (`source` is `flag`, `env` or `settings`), so an agent that passed no flag can see which library was meant.
pub fn set_library_used(path: &Path, source: crate::defaults::Source) {
    *LIBRARY_USED.lock().unwrap() = Some(crate::defaults::library_used_json(path, source));
}

fn add_library_used(m: &mut Map<String, Value>) {
    if let Some(u) = LIBRARY_USED.lock().unwrap().clone() {
        m.entry("library_used").or_insert(u);
    }
}

/// The one result object of a command, pretty-printed.
pub fn print_json(v: Value) -> Result<(), Box<dyn StdError>> {
    println!("{}", serde_json::to_string_pretty(&with_schema(v))?);
    Ok(())
}

/// One JSON line on stdout: `{"schema":1,"event":name, ...fields}`.
pub fn event(name: &str, fields: Value) {
    println!("{}", event_line(name, fields));
}

/// The same line on stderr (progress and notes in `--json` mode).
pub fn event_err(name: &str, fields: Value) {
    eprintln!("{}", event_line(name, fields));
}

fn event_line(name: &str, fields: Value) -> String {
    let mut m = match fields {
        Value::Object(m) => m,
        Value::Null => Map::new(),
        other => {
            let mut m = Map::new();
            m.insert("value".into(), other);
            m
        }
    };
    m.insert("schema".into(), json!(SCHEMA));
    m.insert("event".into(), json!(name));
    if name == "ready" {
        add_library_used(&mut m);
    }
    Value::Object(m).to_string()
}

/// A line for a person: stderr text, or a `note` event on stderr with `--json`.
pub fn note(msg: impl AsRef<str>) {
    if json() {
        event_err("note", json!({ "message": msg.as_ref() }));
    } else {
        eprintln!("{}", msg.as_ref());
    }
}

// ------------------------------------------------------------------------------------------------ errors

/// An error the CLI itself raises, with the message code it carries to `--json` and, when the code alone does
/// not decide it, its own exit code.
#[derive(Debug)]
pub struct CliError {
    pub coded: Coded,
    pub message: String,
    pub exit: Option<u8>,
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl StdError for CliError {}

impl CliError {
    pub fn new(coded: Coded, message: impl Into<String>) -> Self {
        Self { coded, message: message.into(), exit: None }
    }

    pub fn with_exit(mut self, exit: u8) -> Self {
        self.exit = Some(exit);
        self
    }
}

/// A wrong command line (exit 64): a missing option, a value that is not one of the allowed words.
pub fn usage(msg: impl Into<String>) -> Box<dyn StdError> {
    let message: String = msg.into();
    Box::new(CliError::new(Coded::new(Code::InvalidRequest).with("detail", message.clone()), message).with_exit(exit::USAGE))
}

/// A check that said no (does not fit, a guard refuses): exit 2.
pub fn check_failed(msg: impl Into<String>) -> Box<dyn StdError> {
    let message: String = msg.into();
    Box::new(CliError::new(Coded::new(Code::InvalidRequest).with("detail", message.clone()), message).with_exit(exit::CHECK_FAILED))
}

/// A refusal from a gateway's management API: its `error` object, kept as it came.
pub fn api_error(status: u16, body: &Value, fallback: &str) -> Box<dyn StdError> {
    let err = body.get("error");
    let text = |k: &str| err.and_then(|e| e.get(k)).and_then(Value::as_str).map(str::to_string);
    let message = text("message").unwrap_or_else(|| fallback.to_string());
    let code = text("code").or_else(|| text("type")).and_then(|c| Code::parse(&c));
    let coded = match code {
        Some(code) => Coded { code, params: err.and_then(|e| e.get("params")).and_then(Value::as_object).cloned().unwrap_or_default() },
        None => Coded::new(Code::HttpError).with("detail", format!("HTTP {status}: {message}")),
    };
    Box::new(CliError::new(coded, format!("{message} (HTTP {status})")))
}

fn coded_of(e: &(dyn StdError + 'static)) -> Option<Coded> {
    if let Some(c) = e.downcast_ref::<CliError>() {
        return Some(c.coded.clone());
    }
    if let Some(c) = e.downcast_ref::<plinth_core::Error>() {
        return Some(c.coded());
    }
    if let Some(c) = e.downcast_ref::<plinth_engines::Error>() {
        return Some(c.coded());
    }
    if let Some(c) = e.downcast_ref::<plinth_hub::HubError>() {
        return Some(c.coded());
    }
    if let Some(c) = e.downcast_ref::<plinth_runtime::Error>() {
        return Some(c.coded());
    }
    if let Some(c) = e.downcast_ref::<plinth_runtime::budget::BudgetError>() {
        return Some(c.coded());
    }
    if let Some(c) = e.downcast_ref::<std::io::Error>() {
        return Some(Coded::new(Code::IoError).with("path", "").with("detail", c.to_string()));
    }
    None
}

fn io_not_found(e: &(dyn StdError + 'static)) -> bool {
    use std::io::ErrorKind::NotFound;
    if let Some(c) = e.downcast_ref::<std::io::Error>() {
        return c.kind() == NotFound;
    }
    // every error type of the workspace that wraps an i/o error exposes it as its `source`
    e.source().and_then(|s| s.downcast_ref::<std::io::Error>()).is_some_and(|c| c.kind() == NotFound)
}

/// The exit code a message code stands for. Codes that mean "not there" give 3, "something is running" 4,
/// "stopped on request" 5, "a check or a guard said no" (corrupt or mismatching bytes, budget, disk) 2; everything else is a plain error (1).
pub fn exit_for(code: Code) -> u8 {
    use Code::*;
    match code {
        HubNotFound | BlobMissing | NoBuild | ShardMissing | NotRunning | NoModelRunning | NoBenchRunning | ModelNotFound | ProfileNotFound | MmprojNotFound | DraftNotFound => exit::MISSING,
        // instances (docs/instances-v1.md section 7): no such alias, and an instance that is not running, are "not there"
        InstanceUnknown | InstanceNotRunning => exit::MISSING,
        AlreadyRunning | AnotherModelRunning | AnotherModelLoading | AlreadyLoading | EngineUpdateNeedsStop | EngineUpdateBusy | LibRemoveRunning => exit::BUSY,
        // an instance is running/starting and the operation needs it stopped, or a queue is full
        InstanceRunning | InstanceBusy | InstanceStopping => exit::BUSY,
        // a cleanup of a library's leftovers refuses to delete without a confirmation
        CacheNeedsConfirm => exit::CHECK_FAILED,
        StepCancelled | DownloadCancelled => exit::CANCELLED,
        CorruptBlob | CoreHashMismatch | EngineHashMismatch | DownloadHashMismatch | DownloadSizeMismatch | BudgetExceeded | DiskFull => exit::CHECK_FAILED,
        // a check refused before anything started: the definition is not usable, or the alias is claimed twice
        InstanceUnreadable | InstanceInvalid | InstanceAliasConflict => exit::CHECK_FAILED,
        // one gateway per library (docs/instances-v1.md section 8): another process already serves this library, so
        // this one did not become its gateway and started nothing. A plain error (1), like a gateway that cannot
        // be asked.
        GatewayLocked => exit::ERROR,
        _ => exit::ERROR,
    }
}


/// The message code, the exit code and the English message of an error. The first error in the chain that
/// carries a code decides; an error that carries none (a plain message from the CLI) is `invalid_request`.
pub fn classify(e: &(dyn StdError + 'static)) -> (Coded, u8, String) {
    let message = e.to_string();
    let mut cur: Option<&(dyn StdError + 'static)> = Some(e);
    while let Some(x) = cur {
        if let Some(c) = coded_of(x) {
            let exit = match x.downcast_ref::<CliError>().and_then(|c| c.exit) {
                Some(n) => n,
                None if io_not_found(x) => exit::MISSING,
                None => exit_for(c.code),
            };
            return (c, exit, message);
        }
        cur = x.source();
    }
    (Coded::new(Code::InvalidRequest).with("detail", message.clone()), exit::ERROR, message)
}

/// `{"schema":1,"error":{"code","params","message"}}`
pub fn error_object(coded: &Coded, message: &str) -> Value {
    json!({ "schema": SCHEMA, "error": { "code": coded.code.as_str(), "params": Value::Object(coded.params.clone()), "message": message } })
}

/// Prints the failure of a command (text, or the JSON object on stderr) and returns its exit code.
pub fn report_error(e: &(dyn StdError + 'static)) -> u8 {
    let (coded, exit, message) = classify(e);
    if json() {
        eprintln!("{}", error_object(&coded, &message));
    } else {
        eprintln!("error: {message}");
    }
    exit
}

/// A command line that clap refused. Help and version go to stdout with exit 0; everything else is a usage error.
pub fn report_usage(e: &clap::Error, json_wanted: bool) -> u8 {
    use clap::error::ErrorKind;
    if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand) {
        let _ = e.print();
        return if e.kind() == ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand { exit::USAGE } else { exit::OK };
    }
    if json_wanted {
        let text = e.to_string();
        let message = text.lines().take_while(|l| !l.starts_with("Usage:")).map(|l| l.trim().trim_start_matches("error: ")).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
        let coded = Coded::new(Code::InvalidRequest).with("detail", message.clone());
        eprintln!("{}", error_object(&coded, &message));
    } else {
        let _ = e.print();
    }
    exit::USAGE
}

// ------------------------------------------------------------------------------------------------ guards

/// What a big write is checked against, for `--dry-run`: the free space on the drive (with the reserve
/// that must stay free) and the disk budget `PLINTH_MAX_NEW_BYTES`. Reads only; writes and creates nothing.
pub fn guards(library: &Path, needed: u64, reserve: u64) -> Result<Value, Box<dyn StdError>> {
    // the library folder may not exist yet: the drive is the nearest folder that does
    let mut probe = library;
    while !probe.exists() {
        match probe.parent() {
            Some(p) if !p.as_os_str().is_empty() => probe = p,
            _ => break,
        }
    }
    let free = fs4::available_space(probe).ok();
    let need_free = needed.saturating_add(reserve);
    let disk = json!({
        "dir": probe.display().to_string(),
        "free_bytes": free,
        "needs_free_bytes": need_free,
        "enough": free.is_none_or(|f| f >= need_free),
    });
    let budget = match plinth_runtime::budget::Budget::from_env(library)? {
        None => Value::Null,
        Some(b) => {
            let used = b.used()?;
            json!({
                "env": plinth_runtime::budget::ENV,
                "limit_bytes": b.limit(),
                "used_bytes": used,
                "remaining_bytes": b.limit().saturating_sub(used),
                "enough": needed <= b.limit().saturating_sub(used),
            })
        }
    };
    let ok = disk["enough"].as_bool().unwrap_or(true) && budget.get("enough").and_then(Value::as_bool).unwrap_or(true);
    Ok(json!({ "needed_bytes": needed, "reserve_bytes": reserve, "disk": disk, "budget": budget, "ok": ok }))
}

/// A short sentence for the text mode of `--dry-run`.
pub fn guards_text(g: &Value) -> String {
    let free = g["disk"]["free_bytes"].as_u64().map_or("unknown".to_string(), |f| format!("{:.1} GB", f as f64 / 1e9));
    let mut s = format!(
        "  free space on {}: {} ({}); needs {:.1} GB + {:.1} GB kept free",
        g["disk"]["dir"].as_str().unwrap_or("?"),
        free,
        if g["disk"]["enough"].as_bool().unwrap_or(true) { "enough" } else { "NOT ENOUGH" },
        g["needed_bytes"].as_u64().unwrap_or(0) as f64 / 1e9,
        g["reserve_bytes"].as_u64().unwrap_or(0) as f64 / 1e9,
    );
    if let Some(b) = g["budget"].as_object() {
        s.push_str(&format!(
            "\n  disk budget {}: {} of {} bytes left ({})",
            plinth_runtime::budget::ENV,
            b["remaining_bytes"],
            b["limit_bytes"],
            if b["enough"].as_bool().unwrap_or(true) { "enough" } else { "WOULD BE REFUSED" }
        ));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_exit_table_has_no_number_twice() {
        let all = [exit::OK, exit::ERROR, exit::CHECK_FAILED, exit::MISSING, exit::BUSY, exit::CANCELLED, exit::UPDATE_FAILED, exit::USAGE];
        let mut seen = std::collections::HashSet::new();
        for n in all {
            assert!(seen.insert(n), "exit code {n} is used twice");
            if n != exit::USAGE {
                assert!(EXIT_TABLE.contains(&format!("{n:>2}  ")), "exit code {n} is missing from the help table");
            }
        }
        assert!(EXIT_TABLE.contains("64  usage"));
    }

    #[test]
    fn schema_is_added_once_and_an_existing_one_is_kept() {
        assert_eq!(with_schema(json!({"a": 1}))["schema"], 1);
        assert_eq!(with_schema(json!({"schema": 2, "a": 1}))["schema"], 2);
        assert_eq!(with_schema(json!([1, 2]))["value"], json!([1, 2]));
    }

    #[test]
    fn typed_errors_keep_their_code_and_plain_text_is_invalid_request() {
        let e: Box<dyn StdError> = Box::new(plinth_engines::Error::NotRunning);
        let (c, exit, m) = classify(&*e);
        assert_eq!((c.code, exit), (Code::NotRunning, exit::MISSING));
        assert_eq!(m, "no engine instance is running");

        let e: Box<dyn StdError> = Box::new(plinth_engines::Error::AlreadyRunning { id: "x".into() });
        assert_eq!(classify(&*e).1, exit::BUSY);

        let e: Box<dyn StdError> = "something plain".into();
        let (c, exit, _) = classify(&*e);
        assert_eq!((c.code, exit), (Code::InvalidRequest, exit::ERROR));
        assert_eq!(c.params["detail"], "something plain");

        let e = usage("pass --library");
        assert_eq!(classify(&*e).1, exit::USAGE);
    }

    #[test]
    fn a_missing_file_is_exit_3_and_the_error_object_has_its_four_parts() {
        let io = std::io::Error::from(std::io::ErrorKind::NotFound);
        let e: Box<dyn StdError> = Box::new(io);
        assert_eq!(classify(&*e).1, exit::MISSING);
        let (c, _, m) = classify(&*e);
        let v = error_object(&c, &m);
        assert_eq!(v["schema"], 1);
        assert!(v["error"]["code"].is_string() && v["error"]["params"].is_object() && v["error"]["message"].is_string());
    }

    #[test]
    fn a_gateway_refusal_keeps_its_code_and_params() {
        let body = json!({"error": {"message": "no model", "type": "no_model_running", "code": "no_model_running", "params": {}}});
        let e = api_error(409, &body, "x");
        let (c, exit, m) = classify(&*e);
        assert_eq!((c.code, exit), (Code::NoModelRunning, exit::MISSING));
        assert!(m.contains("HTTP 409"));
    }
}
