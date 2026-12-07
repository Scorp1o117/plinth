use serde::Serialize;

pub type Result<T> = std::result::Result<T, HubError>;

/// Errors of the hub. Messages are written for a person: they say what failed and on which endpoint.
/// The token is never part of any message.
#[derive(Debug, thiserror::Error)]
pub enum HubError {
    #[error("repository or file not found: {what}")]
    NotFound { what: String },

    #[error("{what} needs a Hugging Face login (private or gated); add a token in settings")]
    AuthRequired { what: String },

    #[error("could not reach any endpoint for {what}: {attempts}")]
    Unreachable { what: String, attempts: String },

    #[error("{endpoint} answered HTTP {status} for {what}")]
    Http { endpoint: String, status: u16, what: String },

    #[error("bad response from {endpoint} for {what}: {detail}")]
    BadResponse { endpoint: String, what: String, detail: String },

    #[error("invalid GGUF header: {0}")]
    Gguf(String),

    #[error("GGUF header does not fit in the {cap} byte window cap (needs at least {needed})")]
    GgufTooLarge { cap: u64, needed: u64 },

    #[error("invalid safetensors header: {0}")]
    Safetensors(String),

    #[error("invalid config: {0}")]
    Config(String),

    #[error("invalid input: {0}")]
    Input(String),

    #[error("i/o error: {0}")]
    Io(String),
}

impl Serialize for HubError {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl From<std::io::Error> for HubError {
    fn from(e: std::io::Error) -> Self {
        HubError::Io(e.to_string())
    }
}

impl plinth_core::msg::HasCode for HubError {
    fn coded(&self) -> plinth_core::msg::Coded {
        use plinth_core::msg::{Code as C, Coded};
        match self {
            HubError::NotFound { what } => Coded::new(C::HubNotFound).with("what", what.clone()),
            HubError::AuthRequired { what } => Coded::new(C::HubAuthRequired).with("what", what.clone()),
            HubError::Unreachable { what, attempts } => Coded::new(C::HubUnreachable).with("what", what.clone()).with("attempts", attempts.clone()),
            HubError::Http { endpoint, status, what } => {
                Coded::new(C::HubHttp).with("endpoint", endpoint.clone()).with("status", *status).with("what", what.clone())
            }
            HubError::BadResponse { endpoint, what, detail } => {
                Coded::new(C::HubBadResponse).with("endpoint", endpoint.clone()).with("what", what.clone()).with("detail", detail.clone())
            }
            HubError::Gguf(m) => Coded::new(C::HubBadHeader).with("kind", "gguf").with("detail", m.clone()),
            HubError::Safetensors(m) => Coded::new(C::HubBadHeader).with("kind", "safetensors").with("detail", m.clone()),
            HubError::Config(m) => Coded::new(C::HubBadHeader).with("kind", "config").with("detail", m.clone()),
            HubError::GgufTooLarge { cap, needed } => Coded::new(C::HubHeaderTooLarge).with("cap", *cap).with("needed", *needed),
            HubError::Input(m) => Coded::new(C::HubInput).with("detail", m.clone()),
            HubError::Io(m) => Coded::new(C::HubIo).with("detail", m.clone()),
        }
    }
}

#[cfg(test)]
mod code_tests {
    use super::*;
    use plinth_core::msg::HasCode;

    #[test]
    fn every_variant_gives_a_complete_message() {
        let s = || "x".to_string();
        let all = vec![
            HubError::NotFound { what: s() },
            HubError::AuthRequired { what: s() },
            HubError::Unreachable { what: s(), attempts: s() },
            HubError::Http { endpoint: s(), status: 500, what: s() },
            HubError::BadResponse { endpoint: s(), what: s(), detail: s() },
            HubError::Gguf(s()),
            HubError::GgufTooLarge { cap: 1, needed: 2 },
            HubError::Safetensors(s()),
            HubError::Config(s()),
            HubError::Input(s()),
            HubError::Io(s()),
        ];
        for e in &all {
            let c = e.coded();
            assert!(c.missing().is_empty(), "{e}: missing {:?}", c.missing());
            assert_eq!(c.params.len(), c.code.params().len(), "{e}");
        }
    }
}
