//! `plinth engine preview --stdin`: validate one untrusted custom engine description from
//! bounded non-interactive standard input and check one model format without touching a
//! library, configuration, engine build, filesystem, network, probe or process.
//!
//! This reuses `contract::custom::Description::import` and `preview(format, None)`.
//! It has no build identity or independent capability evidence, so every answer
//! stays unknown, external, and neither authorized nor executed.

use std::io::{IsTerminal, Read};

use plinth_engines::contract::{
    custom::{Description, Preview},
    ManifestTrust, ModelFormat, Support,
};
use serde_json::json;

use crate::out::{self, exit};

const MAX_DESCRIPTION_BYTES: usize = 16 * 1024;
pub(crate) const FORMAT_EXPECTED: &str = "expected a model format: gguf, strata_pack, basalt_pack or sherpa_onnx";
pub(crate) const STDIN_REQUIRED: &str = "engine preview needs --stdin to read the description from standard input";
pub(crate) const STDIN_TERMINAL: &str = "engine preview needs a non-interactive description on standard input";

pub(crate) fn run(format_word: &str) -> Result<u8, Box<dyn std::error::Error>> {
    let format: ModelFormat = serde_json::from_value(serde_json::Value::String(format_word.to_string()))
        .map_err(|_| out::usage(FORMAT_EXPECTED))?;
    if std::io::stdin().is_terminal() {
        return Err(out::usage(STDIN_TERMINAL));
    }
    let mut reader = std::io::stdin().lock().take((MAX_DESCRIPTION_BYTES + 1) as u64);
    let mut input = String::new();
    reader
        .read_to_string(&mut input)
        .map_err(|_| out::usage("expected a UTF-8 engine description up to 16 KiB"))?;
    let description = Description::import(&input).map_err(|error| out::usage(error))?;
    let view = description.preview(format, None);
    if out::json() {
        out::print_json(summary(&view))?;
    } else {
        print_text(&view);
    }
    Ok(exit::OK)
}

fn format_word(format: ModelFormat) -> &'static str {
    match format {
        ModelFormat::Gguf => "gguf",
        ModelFormat::StrataPack => "strata_pack",
        ModelFormat::BasaltPack => "basalt_pack",
        ModelFormat::SherpaOnnx => "sherpa_onnx",
    }
}

fn trust_word(trust: &ManifestTrust) -> &'static str {
    match trust {
        ManifestTrust::BuiltIn => "built_in",
        ManifestTrust::Bundled { .. } => "bundled",
        ManifestTrust::External => "external",
    }
}

fn support_word(support: &Support) -> &'static str {
    match support {
        Support::Yes => "yes",
        Support::No { .. } => "no",
        Support::Unknown { .. } => "unknown",
    }
}

fn support_reason(support: &Support) -> &str {
    match support {
        Support::Yes => "independent evidence reported support",
        Support::No { reason } => reason,
        Support::Unknown { why } => why,
    }
}

fn summary(view: &Preview<'_>) -> serde_json::Value {
    let support = support_word(&view.support);
    json!({
        "format": format_word(view.format),
        "declared": view.declared,
        "support": support,
        "unknown": support == "unknown",
        "evidence": support_reason(&view.support),
        "trust": trust_word(&view.trust),
        "loadable": view.trust.loadable(),
        "slots": view.slots(),
        "fixed_args": view.fixed_args(),
        "authorized": false,
        "executed": false,
    })
}

fn print_text(view: &Preview<'_>) {
    println!("custom engine preview (read-only)");
    println!("  format: {}", format_word(view.format));
    println!("  declared: {}", if view.declared { "yes" } else { "no" });
    println!("  independent evidence: {} ({})", support_word(&view.support), support_reason(&view.support));
    println!("  trust: {} (loadable: {})", trust_word(&view.trust), view.trust.loadable());
    let slots = view.slots();
    if slots.is_empty() {
        println!("  slots: none");
    } else {
        println!("  slots: {}", slots.join(", "));
    }
    println!("  fixed args: {}", view.fixed_args());
    println!("  authorized: no; executed: no");
}
