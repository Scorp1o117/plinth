//! Backend errors as a code, its parameters and the buttons for the next step. No sentence is built here: the UI words
//! the code from its catalog (`ui/i18n`), in the language the user chose. The action names are the ones `ui/js` handles
//! (`errorBlock`); a button's label is the catalog key `act.<name>`.

use plinth_core::msg::{Code, Coded, HasCode};
use serde_json::{json, Value};

/// `(label key, action)`
pub type Next = (&'static str, &'static str);

pub struct UiErr {
    pub coded: Coded,
    pub next: Vec<Next>,
    /// Optional coded cause, serialized as the existing top-level `cause` field when present.
    pub cause: Option<Coded>,
}

pub const RETRY: Next = ("act.retry", "retry");
pub const OPEN_NETWORK: Next = ("act.open_network", "open_settings");
pub const OPEN_SETTINGS: Next = ("act.open_settings", "open_settings");
pub const CHOOSE_LOCATION: Next = ("act.choose_location", "choose_location");
pub const CHOOSE_SMALLER: Next = ("act.choose_smaller", "choose_file");
pub const CHOOSE_OTHER_FILE: Next = ("act.choose_other_file", "choose_file");
pub const CHOOSE_OTHER_MODEL: Next = ("act.choose_other_model", "choose_file");
pub const REPREPARE: Next = ("act.reprepare", "choose_location");
pub const TRY_AGAIN: Next = ("act.try_again", "retry_launch");
pub const OPEN_LOGS: Next = ("act.open_logs", "open_logs");
pub const GO_WORKSPACE: Next = ("act.go_workspace", "open_workspace");
pub const GO_PREPARE: Next = ("act.go_prepare", "choose_location");
pub const GO_ENGINES: Next = ("act.go_engines", "choose-engine");
pub const GO_LAUNCH: Next = ("act.go_launch", "open_workspace");
pub const GO_PARAMS: Next = ("act.go_params", "open_params");
pub const GO_MODELS: Next = ("act.go_models", "choose_file");
pub const SWITCH_LLAMACPP: Next = ("act.switch_llamacpp", "choose_file");
pub const CHOOSE_PLE: Next = ("act.choose_ple", "choose_ple");
/// Open the folder the model's own files are in (a native package's tokenizer folder and PLE table belong there).
pub const OPEN_MODEL_FOLDER: Next = ("act.open_model_folder", "open_model_folder");
pub const CHOOSE_SMALLER_FILE: Next = ("act.choose_smaller_file", "choose_file");
pub const REPREPARE_RETRY: Next = ("act.reprepare", "retry");

const RETRY_NET: &[Next] = &[RETRY, OPEN_NETWORK];
const SPACE: &[Next] = &[CHOOSE_LOCATION, CHOOSE_SMALLER];
const LOGS: &[Next] = &[TRY_AGAIN, OPEN_LOGS];

/// The buttons that belong to a code when nothing more specific is known.
pub fn default_next(code: Code) -> Vec<Next> {
    use Code as C;
    let v: &[Next] = match code {
        C::DiskSpaceLow | C::DiskFull | C::PermissionDenied | C::CopyNoSpace | C::ConvertSpaceReserveReached => SPACE,
        C::ConvertWriteCapReached => &[REPREPARE_RETRY, OPEN_LOGS],
        C::ConvertFreeSpaceUnreadable => &[CHOOSE_LOCATION, OPEN_LOGS],
        C::AllEndpointsFailed | C::HttpError | C::DownloadHashMismatch | C::DownloadSizeMismatch | C::RemoteChanged | C::EngineDownloadFailed | C::EngineHashMismatch | C::ArchiveUnreadable => RETRY_NET,
        // A refused manifest: retry once the source is fixed, or point the update card at another source.
        C::AppUpdateSignature | C::AppUpdateSignatureMissing => &[RETRY, OPEN_SETTINGS],
        C::AppUpdateStale | C::AppUpdateDowngrade => &[RETRY, OPEN_LOGS],
        C::IoError => &[CHOOSE_LOCATION, OPEN_LOGS],
        C::SettingsInvalid => &[OPEN_SETTINGS],
        C::DownloadCancelled | C::StepCancelled | C::NotRunning => &[],
        // The folder in use stays in the list; the person switches in the same card, so no button leads elsewhere.
        C::LibRootInUse => &[],
        C::StartOutOfMemory => &[TRY_AGAIN, CHOOSE_SMALLER, OPEN_LOGS],
        C::StartUnknownArch => &[CHOOSE_OTHER_MODEL, OPEN_LOGS],
        C::StartModelUnreadable => &[REPREPARE, OPEN_LOGS],
        C::ShardMissing => &[CHOOSE_PLE, REPREPARE, OPEN_LOGS],
        C::StartPortInUse | C::StartFailed | C::NoBuild => LOGS,
        // Windows' application control policy refused the unsigned engine (issue #172): the sentence says what to change in
        // Windows Security, and trying again after that is the next step; the logs hold Windows' own words.
        C::StartBlockedByAppControl => LOGS,
        C::NotGguf => &[CHOOSE_OTHER_FILE],
        // No PLE table in the model's shards (issue #62): choose the file yourself, or use another engine.
        C::StrataNoPleSource => &[CHOOSE_PLE, SWITCH_LLAMACPP],
        // A native package without its companions (issues #75, #94): open the model folder to add them, or choose the PLE
        // file yourself. A companion selected as the model points at the folder that holds the pack.
        C::StrataPleMissing => &[OPEN_MODEL_FOLDER, CHOOSE_PLE, OPEN_LOGS],
        C::StrataTokenizerMissing => &[OPEN_MODEL_FOLDER, OPEN_LOGS],
        C::StrataShapeUnsupported => &[CHOOSE_OTHER_MODEL],
        C::StrataSidecarOnly | C::StrataSidecarChosen => &[OPEN_MODEL_FOLDER, CHOOSE_OTHER_MODEL],
        C::Unsupported => &[CHOOSE_OTHER_MODEL],
        C::AlreadyRunning => &[GO_WORKSPACE],
        C::GatewayFailed => &[OPEN_SETTINGS],
        // A picture attached to a text-only model (issue #239): the composer offers another model; the other
        // attachment refusals are fixed in the composer itself, so they offer nothing.
        C::ChatVisionRequired => &[CHOOSE_OTHER_MODEL],
        C::ChatAttachmentCount | C::ChatAttachmentType | C::ChatAttachmentSize => &[],
        C::QengNinferMissing => &[GO_ENGINES],
        C::InstanceEngineUnavailable => &[GO_WORKSPACE],
        _ => &[OPEN_LOGS],
    };
    v.to_vec()
}

/// A test (and a log) can print a `UiErr` as the coded JSON it answers with, rather than only through `.plain()`.
impl std::fmt::Debug for UiErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let cause = self.cause.as_ref().map(|c| c.to_json());
        f.debug_struct("UiErr").field("coded", &self.coded.to_json()).field("next", &self.next).field("cause", &cause).finish()
    }
}

impl UiErr {
    pub fn new(coded: Coded, next: &[Next]) -> UiErr {
        UiErr { coded, next: next.to_vec(), cause: None }
    }

    /// A code with the buttons that normally go with it.
    pub fn of(coded: Coded) -> UiErr {
        let next = default_next(coded.code);
        UiErr { coded, next, cause: None }
    }

    /// Attach an optional structured cause; serialization keeps the existing shape when this is absent.
    pub fn with_cause(mut self, cause: Coded) -> UiErr {
        self.cause = Some(cause);
        self
    }

    /// `{ code, params, next: [{key, action}] }` (plus `cause` only when present); the UI words it.
    pub fn json(&self) -> Value {
        let mut v = json!({ "code": self.coded.code.as_str(), "params": Value::Object(self.coded.params.clone()), "next": self.next.iter().map(|(k, a)| json!({ "key": k, "action": a })).collect::<Vec<_>>() });
        if let Some(cause) = &self.cause {
            v["cause"] = cause.to_json();
        }
        v
    }

    /// For commands that return `Result<_, String>`: the code and parameters as JSON text, which `api.js` reads back.
    /// An optional cause is included in the same top-level `cause` field; errors without one serialize as before.
    pub fn plain(&self) -> String {
        match &self.cause {
            None => coded_string(&self.coded),
            Some(cause) => {
                let mut v = self.coded.to_json();
                v["cause"] = cause.to_json();
                v.to_string()
            }
        }
    }

    /// English, for the log file.
    pub fn english(&self) -> String {
        self.coded.english()
    }
}

/// A coded message from a code and `(name, value)` parameters.
pub fn coded(code: Code, params: &[(&str, Value)]) -> Coded {
    let mut c = Coded::new(code);
    for (k, v) in params {
        c = c.with(k, v.clone());
    }
    c
}

/// The JSON of a coded message without parameters.
pub fn m(code: Code) -> Value {
    Coded::new(code).to_json()
}

/// The JSON of a coded message with parameters.
pub fn mp(code: Code, params: &[(&str, Value)]) -> Value {
    coded(code, params).to_json()
}

/// A coded error string for a command that returns `Result<_, String>`.
pub fn err(code: Code, params: &[(&str, Value)]) -> String {
    coded_string(&coded(code, params))
}

/// An error whose sentence is the code, preceded by the sentence of the one that caused it (`cause`, as the JSON text of a
/// coded error). The UI joins the two.
pub fn with_cause(code: Code, cause_json: &str) -> String {
    let cause: Value = serde_json::from_str(cause_json).unwrap_or_else(|_| json!({ "code": "internal_error", "params": { "detail": cause_json } }));
    let mut v = coded(code, &[]).to_json();
    v["cause"] = cause;
    v.to_string()
}

/// A `UiErr` from a code, its parameters and the buttons.
pub fn ui(code: Code, params: &[(&str, Value)], next: &[Next]) -> UiErr {
    UiErr::new(coded(code, params), next)
}

/// A coded message as the error string of a command.
pub fn coded_string(c: &Coded) -> String {
    c.to_json().to_string()
}

pub fn from_runtime(e: &plinth_runtime::Error) -> UiErr {
    UiErr::of(e.coded())
}

pub fn from_engines(e: &plinth_engines::Error) -> UiErr {
    UiErr::of(e.coded())
}

/// The proxy address a settings string asks for, as a URL: `Ok(None)` when no proxy is set (the builder then keeps
/// the system proxy — never `no_proxy()`, which would cut off a machine that needs its system proxy to reach
/// anything, issue #83), `Ok(Some(_))` for a parseable address, `Err(..)` naming the caller's code for a bad one.
/// The hub applies the same rule (`plinth_hub::client`): a configured-but-unparseable proxy is an error, never
/// silently ignored.
pub fn parse_proxy(proxy: &Option<String>, bad_code: Code) -> Result<Option<reqwest::Url>, Coded> {
    match proxy {
        None => Ok(None),
        Some(p) => p.parse::<reqwest::Url>().map(Some).map_err(|e| Coded::new(bad_code).with("detail", e.to_string())),
    }
}

/// Search and probe failures: the code and parameters as the error string.
pub fn from_hub(e: &plinth_hub::HubError) -> String {
    coded_string(&e.coded())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start_failed(tail: &str) -> UiErr {
        from_engines(&plinth_engines::Error::StartFailed { reason: "exited".into(), log_tail: tail.into(), run_dir: None })
    }

    #[test]
    fn out_of_memory_points_to_a_smaller_file() {
        let u = start_failed("ggml_backend_cuda_buffer_type_alloc_buffer: allocating 20000 MiB failed\ncudaMalloc failed: out of memory");
        assert_eq!(u.coded.code, Code::StartOutOfMemory);
        assert!(u.json()["next"].as_array().unwrap().iter().any(|n| n["action"] == "choose_file"));
    }

    #[test]
    fn unknown_architecture_is_named() {
        assert_eq!(start_failed("llama_model_load: error loading model: unknown model architecture: 'foo'").coded.code, Code::StartUnknownArch);
    }

    #[test]
    fn a_start_failure_surfaces_the_engines_error_line_and_run_folder() {
        // the owner's 16 GB Basalt run: the engine's log line and its run folder, not only HTTP 503
        let run = "D:\\Plinth\\runs\\20261209-224040-basalt";
        let e = plinth_engines::Error::StartFailed {
            reason: "the engine refused its first request (HTTP 503)".into(),
            log_tail: "[stderr.log]
error: --resident-budget-gib 3.1 too high: 9.0 GiB free, 7.6 GiB reserve, file cache and the driver's page tracking; max 1.3
".into(),
            run_dir: Some(std::path::PathBuf::from(run)),
        };
        let u = from_engines(&e);
        assert_eq!(u.coded.code, Code::StartFailed);
        assert_eq!(u.coded.params["engine_error"].as_str(), Some("error: --resident-budget-gib 3.1 too high: 9.0 GiB free, 7.6 GiB reserve, file cache and the driver's page tracking; max 1.3"));
        assert_eq!(u.coded.params["run_dir"].as_str(), Some(run));
        assert!(u.coded.missing().is_empty(), "missing {:?}", u.coded.missing());
        assert!(u.english().contains("--resident-budget-gib 3.1 too high"), "{}", u.english());
        assert!(u.json()["next"].as_array().unwrap().iter().any(|n| n["action"] == "open_logs"), "{}", u.json());
    }

    #[test]
    fn a_policy_blocked_engine_is_worded_as_one_and_offers_the_logs() {
        // issue #172: what the reporter saw was "The engine did not start" and an `os error 4551`
        let e = plinth_engines::Error::start_spawn(
            std::path::Path::new(r"D:\Plinth\engines\llama_cpp\b12971-cuda13\llama-server.exe"),
            std::path::Path::new(r"D:\Plinth\runs\20261211-032555-llama_cpp"),
            std::io::Error::from_raw_os_error(4551),
        );
        let u = from_engines(&e);
        assert_eq!(u.coded.code, Code::StartBlockedByAppControl);
        assert_eq!(u.coded.params["path"].as_str(), Some(r"D:\Plinth\engines\llama_cpp\b12971-cuda13\llama-server.exe"));
        assert!(u.coded.missing().is_empty(), "missing {:?}", u.coded.missing());
        assert!(u.json()["next"].as_array().unwrap().iter().any(|n| n["action"] == "open_logs"), "{}", u.json());
    }

    #[test]
    fn an_unrecognised_failure_still_offers_the_logs() {
        let u = start_failed("something odd");
        assert_eq!(u.coded.code, Code::StartFailed);
        assert!(u.json()["next"].as_array().unwrap().iter().any(|n| n["action"] == "open_logs"));
    }

    #[test]
    fn a_budget_refusal_is_its_own_code_with_numbers() {
        let b = plinth_runtime::Error::Budget(plinth_runtime::budget::BudgetError::Exceeded { what: "engine download".into(), needed: 6_000_000_000, used: 1_000_000_000, limit: 5_000_000_000, remaining: 4_000_000_000, ledger: "D:\\lib\\.budget.json".into() });
        let u = from_runtime(&b);
        assert_eq!(u.coded.code, Code::BudgetExceeded);
        assert_eq!(u.coded.params["needed"], 6_000_000_000u64);
        assert!(u.coded.missing().is_empty());
    }

    #[test]
    fn a_command_error_string_carries_the_code() {
        let s = from_hub(&plinth_hub::HubError::AuthRequired { what: "x".into() });
        let v: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["code"], "hub_auth_required");
        assert_eq!(v["params"]["what"], "x");
    }

    /// Issue #83: no proxy in settings means no proxy call at all (the system proxy applies); a bad one is an
    /// error naming the caller's code, never a silent fall-through.
    #[test]
    fn a_missing_proxy_leaves_the_builder_alone_and_a_bad_one_is_named() {
        assert!(matches!(parse_proxy(&None, Code::FbProxyBad), Ok(None)));
        assert!(matches!(parse_proxy(&Some("http://127.0.0.1:7890".into()), Code::FbProxyBad), Ok(Some(_))));
        let bad = parse_proxy(&Some("not a proxy at all".into()), Code::FbProxyBad).unwrap_err();
        assert_eq!(bad.code, Code::FbProxyBad);
        assert!(bad.params["detail"].as_str().is_some_and(|d| !d.is_empty()));
        assert!(bad.missing().is_empty());
        // the updater's own code, carried the same way
        let bad = parse_proxy(&Some("://broken".into()), Code::AppUpdateProxyBad).unwrap_err();
        assert_eq!(bad.code, Code::AppUpdateProxyBad);
        assert_eq!(bad.to_json()["code"], "app_update_proxy_bad");
    }

    #[test]
    fn optional_coded_cause_serializes_without_changing_cause_free_errors() {
        let base = Coded::new(Code::QengUnsupported).with("engine", "Strata").with("reason", "raw English reason");
        let cause = Coded::new(Code::StrataPleMissing);
        let with_cause = UiErr::new(base.clone(), &[SWITCH_LLAMACPP]).with_cause(cause.clone());

        let plain: Value = serde_json::from_str(&with_cause.plain()).unwrap();
        assert_eq!(plain["code"], "qeng_unsupported");
        assert_eq!(plain["params"]["engine"], "Strata");
        assert_eq!(plain["params"]["reason"], "raw English reason");
        assert_eq!(plain["cause"]["code"], "strata_ple_missing");
        assert_eq!(plain["cause"]["params"], json!({}));
        assert!(plain.get("next").is_none(), "plain keeps its existing shape and does not start returning next");

        let json = with_cause.json();
        assert_eq!(json["code"], "qeng_unsupported");
        assert_eq!(json["params"]["engine"], "Strata");
        assert_eq!(json["params"]["reason"], "raw English reason");
        assert_eq!(json["next"][0]["key"], "act.switch_llamacpp");
        assert_eq!(json["cause"]["code"], "strata_ple_missing");
        assert_eq!(json["cause"]["params"], json!({}));

        let without = UiErr::new(base.clone(), &[SWITCH_LLAMACPP]);
        assert_eq!(serde_json::from_str::<Value>(&without.plain()).unwrap(), base.to_json());
        assert!(without.json().get("cause").is_none());
        assert_eq!(without.json()["next"][0]["key"], "act.switch_llamacpp");
        assert_eq!(with_cause.cause, Some(cause));
    }
}
