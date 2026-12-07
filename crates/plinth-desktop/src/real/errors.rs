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
pub const GO_LAUNCH: Next = ("act.go_launch", "open_workspace");
pub const GO_PARAMS: Next = ("act.go_params", "open_workspace");
pub const GO_MODELS: Next = ("act.go_models", "choose_file");
pub const SWITCH_LLAMACPP: Next = ("act.switch_llamacpp", "choose_file");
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
        C::IoError => &[CHOOSE_LOCATION, OPEN_LOGS],
        C::SettingsInvalid => &[OPEN_SETTINGS],
        C::DownloadCancelled | C::StepCancelled | C::NotRunning => &[],
        C::StartOutOfMemory => &[TRY_AGAIN, CHOOSE_SMALLER, OPEN_LOGS],
        C::StartUnknownArch => &[CHOOSE_OTHER_MODEL, OPEN_LOGS],
        C::StartModelUnreadable | C::ShardMissing => &[REPREPARE, OPEN_LOGS],
        C::StartPortInUse | C::StartFailed | C::NoBuild => LOGS,
        C::NotGguf => &[CHOOSE_OTHER_FILE],
        C::Unsupported => &[CHOOSE_OTHER_MODEL],
        C::AlreadyRunning => &[GO_WORKSPACE],
        C::GatewayFailed => &[OPEN_SETTINGS],
        _ => &[OPEN_LOGS],
    };
    v.to_vec()
}

impl UiErr {
    pub fn new(coded: Coded, next: &[Next]) -> UiErr {
        UiErr { coded, next: next.to_vec() }
    }

    /// A code with the buttons that normally go with it.
    pub fn of(coded: Coded) -> UiErr {
        let next = default_next(coded.code);
        UiErr { coded, next }
    }

    /// `{ code, params, next: [{key, action}] }`; the UI words it.
    pub fn json(&self) -> Value {
        json!({ "code": self.coded.code.as_str(), "params": Value::Object(self.coded.params.clone()), "next": self.next.iter().map(|(k, a)| json!({ "key": k, "action": a })).collect::<Vec<_>>() })
    }

    /// For commands that return `Result<_, String>`: the code and parameters as JSON text, which `api.js` reads back.
    pub fn plain(&self) -> String {
        coded_string(&self.coded)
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

/// Search and probe failures: the code and parameters as the error string.
pub fn from_hub(e: &plinth_hub::HubError) -> String {
    coded_string(&e.coded())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start_failed(tail: &str) -> UiErr {
        from_engines(&plinth_engines::Error::StartFailed { reason: "exited".into(), log_tail: tail.into() })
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
}
