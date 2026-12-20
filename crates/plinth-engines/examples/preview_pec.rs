//! Read only the PEC payload emitted by tools/engine-package/author.py pec.
use plinth_engines::contract::{custom::Description, ModelFormat, Support};
use std::io::{self, Read};

fn preview(json: &str, format: ModelFormat) -> Result<serde_json::Value, &'static str> {
    let description = Description::import(json)?;
    let view = description.preview(format, None);
    Ok(serde_json::json!({
        "id": view.engine_id.as_str(),
        "relativeExecutable": view.executable,
        "args": view.args,
        "format": view.format,
        "declared": view.declared,
        "loadable": view.trust.loadable(),
        "unknown": matches!(view.support, Support::Unknown { .. }),
    }))
}

fn main() -> Result<(), &'static str> {
    let format = std::env::args().nth(1).ok_or("expected PEC format")?;
    let format = serde_json::from_value(format.into()).map_err(|_| "invalid PEC format")?;
    let mut json = String::new();
    io::stdin()
        .take(16 * 1024 + 1)
        .read_to_string(&mut json)
        .map_err(|_| "expected UTF-8 description")?;
    println!("{}", preview(&json, format)?);
    Ok(())
}

#[test]
fn firefly_claims_are_not_build_evidence() {
    const SAMPLE: &str = include_str!("../../../tools/engine-package/firefly.json");
    let package: serde_json::Value = serde_json::from_str(SAMPLE).unwrap();
    let json = package["engine"].to_string();
    for (format, declared) in [(ModelFormat::Gguf, true), (ModelFormat::BasaltPack, false)] {
        let view = preview(&json, format).unwrap();
        assert_eq!(view["id"], package["id"]);
        assert_eq!(view["declared"], declared);
        assert_eq!(view["unknown"], true);
        assert_eq!(view["loadable"], false);
    }
}
