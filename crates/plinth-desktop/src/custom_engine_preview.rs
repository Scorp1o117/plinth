//! Read-only desktop bridge for previewing an untrusted custom engine description.
//!
//! This module only maps the existing inert PEC contract (`Description::import` and
//! `Description::preview`) to a safe, display-only summary. It performs no filesystem,
//! network, process, persistence, authorization or execution work.

use plinth_engines::contract::{
    custom::Description,
    ManifestTrust, ModelFormat, Support,
};
use serde::Deserialize;
use serde_json::{json, Value};

pub(crate) const MAX_DESCRIPTION_BYTES: usize = 16 * 1024;
pub(crate) const ERROR_TOO_LARGE: &str = "custom_engine_description_too_large";
pub(crate) const ERROR_INVALID_FORMAT: &str = "custom_engine_description_invalid_format";
pub(crate) const ERROR_INVALID: &str = "custom_engine_description_invalid";

#[derive(Deserialize)]
pub struct CustomEnginePreviewReq {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub format: String,
}

/// Validate one pasted PEC description and return only the safe preview summary.
/// Errors are fixed codes; untrusted input, paths, flags and argument values are never echoed.
pub(crate) fn preview_description(req: CustomEnginePreviewReq) -> Result<Value, &'static str> {
    let format: ModelFormat = serde_json::from_value(Value::String(req.format))
        .map_err(|_| ERROR_INVALID_FORMAT)?;
    if req.description.len() > MAX_DESCRIPTION_BYTES {
        return Err(ERROR_TOO_LARGE);
    }
    let description = Description::import(&req.description).map_err(|_| ERROR_INVALID)?;
    let view = description.preview(format, None);
    let support = match &view.support {
        Support::Yes => "yes",
        Support::No { .. } => "no",
        Support::Unknown { .. } => "unknown",
    };
    let trust = match &view.trust {
        ManifestTrust::BuiltIn => "built_in",
        ManifestTrust::Bundled { .. } => "bundled",
        ManifestTrust::External => "external",
    };
    let unknown = matches!(&view.support, Support::Unknown { .. });
    let loadable = view.trust.loadable();
    let slots = view.slots();
    let fixed_args = view.fixed_args();
    let declared = view.declared;
    let result_format = view.format;
    Ok(json!({
        "format": result_format,
        "declared": declared,
        "support": support,
        "unknown": unknown,
        "trust": trust,
        "loadable": loadable,
        "slots": slots,
        "fixed_args": fixed_args,
        "authorized": false,
        "executed": false,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(description: &str, format: &str) -> CustomEnginePreviewReq {
        CustomEnginePreviewReq {
            description: description.to_string(),
            format: format.to_string(),
        }
    }

    #[test]
    fn shared_description_preview_is_declaration_only_and_safe() {
        let out = preview_description(req(
            include_str!("../../plinth-engines/tests/fixtures/preview-slots.json"),
            "gguf",
        ))
        .unwrap();
        assert_eq!(out["format"], "gguf");
        assert_eq!(out["declared"], false);
        assert_eq!(out["support"], "unknown");
        assert_eq!(out["unknown"], true);
        assert_eq!(out["trust"], "external");
        assert_eq!(out["loadable"], false);
        assert_eq!(out["slots"], json!(["model", "port", "loopback"]));
        assert_eq!(out["fixed_args"], 3);
        assert_eq!(out["authorized"], false);
        assert_eq!(out["executed"], false);
        for key in ["engine_id", "executable", "args", "description", "error"] {
            assert!(out.get(key).is_none(), "unexpected field {key}");
        }
    }

    #[test]
    fn declared_format_is_answered_without_authority() {
        let input = r#"{"schema":1,"contract":"plinth.engine/v1","engine_id":"fixture-preview","executable":"bin/fixture","args":["--model","{model}","--port","{port}"],"formats":["gguf"]}"#;
        let out = preview_description(req(input, "gguf")).unwrap();
        assert_eq!(out["declared"], true);
        assert_eq!(out["slots"], json!(["model", "port"]));
        assert_eq!(out["fixed_args"], 2);
        assert_eq!(out["trust"], "external");
        assert_eq!(out["loadable"], false);
        let other = preview_description(req(input, "basalt_pack")).unwrap();
        assert_eq!(other["format"], "basalt_pack");
        assert_eq!(other["declared"], false);
        assert_eq!(other["support"], "unknown");
    }

    #[test]
    fn rejects_bad_input_with_fixed_codes_and_no_echo() {
        let secret = "PRIVATE-SECRET-LITERAL";
        let bad = format!(
            r#"{{"schema":1,"contract":"plinth.engine/v1","engine_id":"fixture","executable":"bin/x","args":["--model","{{model}}","--port","{{port}}","--host","{secret}"],"formats":[]}}"#
        );
        assert_eq!(preview_description(req(&bad, "gguf")), Err(ERROR_INVALID));
        assert_eq!(preview_description(req("", "gguf")), Err(ERROR_INVALID));
        assert_eq!(
            preview_description(req("{}", secret)),
            Err(ERROR_INVALID_FORMAT)
        );
        assert_eq!(
            preview_description(req(&" ".repeat(MAX_DESCRIPTION_BYTES + 1), "gguf")),
            Err(ERROR_TOO_LARGE)
        );
        let exact = format!(
            "{}{}",
            include_str!("../../plinth-engines/tests/fixtures/preview-slots.json"),
            " ".repeat(MAX_DESCRIPTION_BYTES - include_str!("../../plinth-engines/tests/fixtures/preview-slots.json").len())
        );
        assert!(preview_description(req(&exact, "gguf")).is_ok());
        assert!(!ERROR_INVALID.contains(secret));
        assert!(!ERROR_INVALID_FORMAT.contains(secret));
    }
}
