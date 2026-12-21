//! Import and preview an untrusted custom engine description. This is deliberately
//! separate from a loadable PEC manifest. No filesystem access, probing or substitution.
//! The program is relative to a separately chosen build root. A future loader still
//! needs provenance, canonical containment and explicit consent before any execution.

use super::{
    Capabilities, ContractVersion, EngineKey, ManifestTrust, ModelFormat, Support,
    CONTRACT_VERSION, SCHEMA,
};
use serde::{Deserialize, Serialize};

const MAX_BYTES: usize = 16 * 1024;

// Deserialize directly into a closed schema so duplicate keys cannot be overwritten
// and credentials, environment overrides and trust claims cannot hitch a ride.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    schema: u32,
    contract: ContractVersion,
    engine_id: EngineKey,
    executable: String,
    args: Vec<String>,
    #[serde(default)]
    formats: Vec<ModelFormat>,
}

/// Validated, inert data. Only import can create one.
#[derive(Debug, PartialEq, Eq)]
pub struct Description(File);

/// File claims and the caller's independent PEC answer are intentionally separate.
/// Absence from the advertised list never means unsupported.
#[derive(Debug)]
pub struct Preview<'a> {
    pub engine_id: &'a EngineKey,
    pub executable: &'a str,
    pub args: &'a [String],
    pub trust: ManifestTrust,
    pub format: ModelFormat,
    pub declared: bool,
    pub support: Support,
}

const BUILTIN_SLOTS: [(&str, &str); 5] = [
    ("{model}", "model"),
    ("{port}", "port"),
    ("{loopback}", "loopback"),
    ("{context}", "context"),
    ("{gpu_layers}", "gpu_layers"),
];

impl Preview<'_> {
    /// Names of the built-in typed placeholders present in the template, in parser order.
    /// Never returns flags, raw arguments, paths, values or user-defined names; unknown
    /// tokens are ignored and duplicate tokens are reported once.
    pub fn slots(&self) -> Vec<&'static str> {
        let present = |token: &str| self.args.chunks_exact(2).any(|pair| pair[1].as_str() == token);
        BUILTIN_SLOTS.iter().filter(|(token, _)| present(token)).map(|(_, name)| *name).collect()
    }

    /// Number of fixed flag/placeholder argument pairs in the template. `Description::import`
    /// already rejects unknown, literal, duplicate or incomplete argument pairs.
    pub fn fixed_args(&self) -> usize {
        self.args.len() / 2
    }
}

impl Description {
    /// Errors never echo untrusted fields, paths or argument values.
    pub fn import(json: &str) -> Result<Self, &'static str> {
        // Derived struct deserialization also accepts positional arrays.
        if json.len() > MAX_BYTES || !json.trim_start().starts_with('{') {
            return Err("expected a description object up to 16 KiB");
        }
        let file: File = serde_json::from_str(json).map_err(|_| "invalid engine description")?;
        if file.schema != SCHEMA || file.contract != CONTRACT_VERSION {
            return Err("unsupported description version");
        }
        if !portable_path(&file.executable) {
            return Err("expected a portable build-relative executable");
        }
        if !valid_args(&file.args) {
            return Err("invalid engine argument template");
        }
        for (index, format) in file.formats.iter().enumerate() {
            if file.formats[..index].contains(format) {
                return Err("duplicate model format");
            }
        }
        Ok(Self(file))
    }

    /// Export only the original declarations, never local evidence.
    pub fn export(&self) -> serde_json::Result<String> {
        serde_json::to_string(&self.0)
    }

    /// Supply capabilities only for an independently identified matching build.
    /// This module cannot associate a build by name or establish trust.
    pub fn preview(&self, format: ModelFormat, observed: Option<&Capabilities>) -> Preview<'_> {
        Preview {
            engine_id: &self.0.engine_id,
            executable: &self.0.executable,
            args: &self.0.args,
            trust: ManifestTrust::External,
            format,
            declared: self.0.formats.contains(&format),
            support: observed.map_or_else(
                || Support::Unknown {
                    why: "no independent build evidence".into(),
                },
                |caps| caps.reads(format),
            ),
        }
    }
}

// Check the same portable grammar on every OS, including Windows aliases,
// device names (even with extensions), drive prefixes and alternate streams.
fn portable_path(path: &str) -> bool {
    path.len() <= 1024
        && path.split('/').all(|part| {
            if part.is_empty()
                || part.len() > 255
                || part.ends_with(['.', ' '])
                || part.starts_with(['-', ' '])
                || !part
                    .chars()
                    .all(|c| c.is_alphanumeric() || " ._-+".contains(c))
            {
                return false;
            }
            let stem = part
                .split('.')
                .next()
                .unwrap_or_default()
                .trim_end()
                .to_ascii_uppercase();
            !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                && !["COM", "LPT"].iter().any(|prefix| {
                    stem.strip_prefix(*prefix)
                        .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
                })
        })
}

// A template is an argv vector, never a shell command. Only typed slots, no
// free-form literals, credentials, bind addresses or response files in v1.
fn valid_args(args: &[String]) -> bool {
    let mut slots = Vec::new();
    let mut pairs = args.chunks_exact(2);
    for pair in &mut pairs {
        let slot = match pair[0].as_str() {
            "-m" | "--model" | "--model-path" => "{model}",
            "--port" | "--server-port" => "{port}",
            "--host" | "--bind" => "{loopback}",
            "-c" | "--ctx-size" => "{context}",
            "-ngl" | "--gpu-layers" | "--n-gpu-layers" => "{gpu_layers}",
            _ => return false,
        };
        if pair[1] != slot || slots.contains(&slot) {
            return false;
        }
        slots.push(slot);
    }
    pairs.remainder().is_empty() && slots.contains(&"{model}") && slots.contains(&"{port}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::FormatSupport;

    const SAMPLE: &str = r#"{
        "schema":1,"contract":"plinth.engine/v1","engine_id":"third-party",
        "executable":"bin/模型 server.exe",
        "args":["--model","{model}","--port","{port}","--host","{loopback}"],
        "formats":["basalt_pack"]
    }"#;

    #[test]
    fn declarations_round_trip_without_authority() {
        let file = Description::import(SAMPLE).unwrap();
        let preview = file.preview(ModelFormat::BasaltPack, None);
        assert!(preview.declared);
        assert!(!preview.trust.loadable());
        assert!(matches!(preview.support, Support::Unknown { .. }));
        assert!(!preview.support.blocks());
        assert_eq!(preview.args[1], "{model}");
        let json = file.export().unwrap();
        assert_eq!(Description::import(&json).unwrap(), file);
        assert!(!json.contains("trust"));
        assert!(!json.contains("support"));
    }

    #[test]
    fn only_independent_evidence_answers_the_format_question() {
        let file = Description::import(SAMPLE).unwrap();
        let mut caps = Capabilities::unknown();
        let unlisted = file.preview(ModelFormat::Gguf, Some(&caps));
        assert!(!unlisted.declared && !unlisted.support.blocks());
        caps.model_formats = FormatSupport::Known {
            formats: vec![ModelFormat::Gguf],
        };
        let verified = file.preview(ModelFormat::Gguf, Some(&caps));
        assert_eq!(verified.support, Support::Yes);
        assert!(!verified.trust.loadable());
        let conflict = file.preview(ModelFormat::BasaltPack, Some(&caps));
        assert!(conflict.declared && conflict.support.blocks());
        let reimport = Description::import(&file.export().unwrap()).unwrap();
        assert!(!reimport
            .preview(ModelFormat::BasaltPack, None)
            .support
            .blocks());
    }

    #[test]
    fn closed_schema_rejects_overrides_and_never_echoes_input() {
        for key in ["trust", "env", "api_key", "headers", "observed", "support"] {
            let input = SAMPLE.replacen('{', &format!(r#"{{"{key}":"private-example","#), 1);
            let error = Description::import(&input).unwrap_err();
            assert!(!error.contains("private-example"));
        }
        for bad in [
            SAMPLE.replace("third-party", "Not a key"),
            SAMPLE.replace("engine/v1", "engine/v2"),
            SAMPLE.replace("schema\":1", "schema\":2"),
            SAMPLE.replace("\"basalt_pack\"", "\"gguf\",\"gguf\""),
            SAMPLE.replace("\"schema\":1", "\"schema\":1,\"schema\":1"),
            SAMPLE.repeat(100),
            r#"[1,"plinth.engine/v1","test","bin/run",["-m","{model}","--port","{port}"],[]]"#
                .into(),
        ] {
            assert!(Description::import(&bad).is_err());
        }
    }

    #[test]
    fn reject_nonportable_paths_on_every_host() {
        for path in [
            "",
            ".",
            "..",
            "../run",
            "bin/../run",
            "a//run",
            "a/./run",
            "/bin/run",
            "C:run",
            "C:/run",
            r"\\host\share\run",
            r"bin\run",
            "run:stream",
            "NUL.exe",
            "com1.log",
            "LPT²",
            "con .exe",
            "bin./run",
            "a /run",
            "a/",
            "%HOME%/x",
            "bin/\u{202e}run",
            "a\nb",
            "a\0b",
            "file://run",
            "x;cmd",
        ] {
            let input = SAMPLE.replace(
                "\"bin/模型 server.exe\"",
                &serde_json::to_string(path).unwrap(),
            );
            assert!(Description::import(&input).is_err(), "{path:?}");
        }
    }

    #[test]
    fn template_has_no_literal_escape_hatch() {
        let sample = SAMPLE
            .replace("--model", "-m")
            .replace("--host", "-ngl")
            .replace("{loopback}", "{gpu_layers}");
        assert!(Description::import(&sample).is_ok());
        for tail in [
            r#""--host","0.0.0.0""#,
            r#""--port","{port}""#,
            r#""-m","{model}""#,
            r#""--api-key","secret""#,
            r#""--api-key=secret""#,
            r#""@file""#,
            r#""--host","{unknown}""#,
            r#""--bind","{model}""#,
            r#""--host","{loopback};run""#,
            r#""--host","$HOME""#,
            r#""--host""#,
        ] {
            let input = SAMPLE.replace(r#""--host","{loopback}""#, tail);
            assert!(Description::import(&input).is_err(), "{tail}");
        }
        for pair in [r#""--model","{model}","#, r#""--port","{port}","#] {
            assert!(Description::import(&SAMPLE.replace(pair, "")).is_err());
        }
    }

    #[test]
    fn preview_lists_only_builtin_slots_and_fixed_count_without_raw_args() {
        let package: serde_json::Value =
            serde_json::from_str(include_str!("../../../../tools/engine-package/firefly.json")).unwrap();
        let firefly = Description::import(&package["engine"].to_string()).unwrap();
        let preview = firefly.preview(ModelFormat::Gguf, None);
        assert_eq!(preview.slots(), vec!["model", "port", "loopback", "context", "gpu_layers"]);
        assert_eq!(preview.fixed_args(), 5);
        assert!(preview.declared);
        assert!(matches!(preview.support, Support::Unknown { .. }));

        // Shared with tools/engine-package/test_author.py so Python and Rust
        // consume one reordered synthetic description without duplicating JSON.
        let shared_text = include_str!("../../tests/fixtures/preview-slots.json");
        let shared = Description::import(shared_text).unwrap();
        assert_eq!(Description::import(&format!("{shared_text}\n")).unwrap(), shared);
        assert_eq!(Description::import(&format!("{shared_text}\r\n")).unwrap(), shared);
        let shared = shared.preview(ModelFormat::Gguf, None);
        let mut shared_slots = shared.slots();
        shared_slots.sort_unstable();
        assert_eq!(shared_slots, vec!["loopback", "model", "port"]);
        assert_eq!(shared.fixed_args(), 3);

        // Defensive summary on arbitrary args: empty, duplicate and unknown tokens do not panic or leak values.
        fn make_preview<'a>(key: &'a EngineKey, exe: &'a str, args: &'a [String]) -> Preview<'a> {
            Preview {
                engine_id: key,
                executable: exe,
                args,
                trust: ManifestTrust::External,
                format: ModelFormat::Gguf,
                declared: false,
                support: Support::Unknown { why: "test".into() },
            }
        }
        let key = EngineKey::new("third-party").unwrap();
        let empty: Vec<String> = Vec::new();
        let view = make_preview(&key, "bin/run", &empty);
        assert!(view.slots().is_empty());
        assert_eq!(view.fixed_args(), 0);
        let duplicates: Vec<String> = ["--model", "{model}", "--model-path", "{model}", "--port", "{port}"]
            .into_iter()
            .map(String::from)
            .collect();
        let view = make_preview(&key, "bin/run", &duplicates);
        assert_eq!(view.slots(), vec!["model", "port"]);
        assert_eq!(view.fixed_args(), 3);
        let unknown: Vec<String> = ["--model", "{model}", "--unknown", "{unknown}", "--port", "{port}"]
            .into_iter()
            .map(String::from)
            .collect();
        let view = make_preview(&key, "bin/run", &unknown);
        assert_eq!(view.slots(), vec!["model", "port"]);
        assert_eq!(view.fixed_args(), 3);
        assert!(!view.support.blocks());

        // Strict import still rejects no-slot, duplicate and sensitive literal templates without echoing them.
        for args in [
            r#"["--api-key","SENSITIVE-LITERAL"]"#,
            r#"["--model","{model}","--port","{port}","--host","SENSITIVE-LITERAL"]"#,
            r#"["--model","{model}","--model-path","{model}","--port","{port}"]"#,
        ] {
            let input = format!(
                r#"{{"schema":1,"contract":"plinth.engine/v1","engine_id":"third-party","executable":"bin/run","args":{args},"formats":[]}}"#
            );
            let error = Description::import(&input).unwrap_err();
            assert!(!error.contains("SENSITIVE-LITERAL") && !error.contains("{model}") && !error.contains("--host"));
        }
        assert!(Description::import(include_str!("../../../../tools/engine-package/firefly.json")).is_err());
    }

    #[test]
    fn declared_unknown_and_changed_observed_capabilities_stay_separate() {
        let file = Description::import(SAMPLE).unwrap();
        let mut observed = Capabilities::unknown();

        // A declaration beside an answered-but-unknown build stays a declaration and never blocks.
        let unknown = file.preview(ModelFormat::BasaltPack, Some(&observed));
        assert!(unknown.declared);
        assert!(matches!(&unknown.support, Support::Unknown { .. }));
        assert!(!unknown.support.blocks());
        assert!(!unknown.trust.loadable());

        // Independent observed support can confirm the declared format, including for the unlisted question.
        observed.model_formats = FormatSupport::Known {
            formats: vec![ModelFormat::BasaltPack],
        };
        let matching = file.preview(ModelFormat::BasaltPack, Some(&observed));
        assert!(matching.declared);
        assert_eq!(&matching.support, &Support::Yes);
        assert!(!matching.trust.loadable());
        let unlisted = file.preview(ModelFormat::Gguf, Some(&observed));
        assert!(!unlisted.declared);
        assert!(unlisted.support.blocks());
        assert!(matches!(&unlisted.support, Support::No { .. }));

        // Changing the observed build evidence re-evaluates the same description; earlier previews stay as they were.
        observed.model_formats = FormatSupport::Known {
            formats: vec![ModelFormat::Gguf],
        };
        let conflict = file.preview(ModelFormat::BasaltPack, Some(&observed));
        assert!(conflict.declared);
        assert!(conflict.support.blocks());
        assert_eq!(&matching.support, &Support::Yes);
        assert!(!matching.support.blocks());

        // A move back to unknown or a fresh import keeps unknown separate from a proven no, and carries no observed support.
        observed.model_formats = FormatSupport::Unknown {
            why: "the replacement build could not be asked".into(),
        };
        let moved_back = file.preview(ModelFormat::BasaltPack, Some(&observed));
        assert!(moved_back.declared);
        assert!(matches!(&moved_back.support, Support::Unknown { .. }));
        assert!(!moved_back.support.blocks());
        let fresh = Description::import(&file.export().unwrap()).unwrap();
        let fresh_preview = fresh.preview(ModelFormat::BasaltPack, None);
        assert!(fresh_preview.declared);
        assert!(matches!(&fresh_preview.support, Support::Unknown { .. }));
        assert!(!fresh_preview.support.blocks());
        assert!(!fresh_preview.trust.loadable());
    }
}
