//! `plinth engine caps`: what each installed engine build can do, and what says so.
//!
//! The command is read-only. It reads a valid `plinth-caps.json` when the build has one and otherwise asks the build in memory
//! (`Mode::Preview`); it writes no record, nothing under the library and nothing under the app-data folder. Exit codes: 0 done,
//! 3 when `--engine` names an engine with no installed build, 64 for a bad flag. The facts themselves never change the exit code.

use std::path::PathBuf;

use clap::Args;
use plinth_core::msg::{Code, Coded};
use plinth_engines::caps::{self, Cap, Caps, Fact, Level, Mode, Tri};
use plinth_engines::{EngineId, InstalledBuild};
use serde_json::{json, Value};

use crate::engines::{parse_word, LibraryArgs};
use crate::out::{self, exit};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Args)]
pub struct CapsArgs {
    #[command(flatten)]
    lib: LibraryArgs,
    /// One engine only: llama_cpp, strata, polystrata or basalt. Default: every installed build of every engine.
    #[arg(long)]
    engine: Option<String>,
    /// Also ask the engine about this model file (`--info <file> --kv`), in memory. Only a Strata build and a `.strata` file can be asked.
    #[arg(long)]
    model: Option<PathBuf>,
}

pub fn run(args: CapsArgs) -> Res<u8> {
    let ids: Vec<EngineId> = match &args.engine {
        Some(e) => vec![parse_word(e)?],
        None => EngineId::ALL.to_vec(),
    };
    let lib = args.lib.library()?;
    let mut rows: Vec<Value> = Vec::new();
    let mut text = String::new();
    for id in ids {
        let ad = args.lib.adapter_for(id)?;
        for b in ad.dynamic().installed() {
            let c = match &args.model {
                Some(m) => caps::of_with_model(&lib, &b, m, Mode::Preview),
                None => caps::of(&lib, &b, Mode::Preview),
            };
            rows.push(build_json(&b, &c));
            text.push_str(&build_text(&b, &c));
        }
    }
    if rows.is_empty() {
        if let Some(e) = &args.engine {
            let msg = format!("No {e} build is installed in this library. See `plinth engine list`.");
            if out::json() {
                let id = args.engine.as_deref().unwrap_or("");
                return Err(Box::new(out::CliError::new(Coded::new(Code::NoBuild).with("engine", id), msg).with_exit(exit::MISSING)));
            }
            println!("{msg}");
            return Ok(exit::MISSING);
        }
    }
    if out::json() {
        out::print_json(json!({ "builds": rows }))?;
    } else if rows.is_empty() {
        println!("No engine build is installed in this library.");
    } else {
        print!("{text}");
    }
    Ok(exit::OK)
}

fn enabled(cap: Cap, f: &Fact) -> bool {
    match f.state {
        Tri::Yes => true,
        Tri::No => false,
        Tri::Unknown => cap.unknown_policy().assume,
    }
}

fn fact_json(cap: Cap, f: &Fact) -> Value {
    json!({
        "label": cap.label(), "state": f.state, "enabled": enabled(cap, f), "evidence": f.evidence, "sentence": caps::sentence_of(cap, f), "at": f.at,
        "declared": f.declared,
    })
}

fn level_json(l: &Level) -> Value {
    let facts: serde_json::Map<String, Value> = l.facts.iter().map(|(c, f)| (c.key().to_string(), fact_json(*c, f))).collect();
    json!({ "facts": facts, "raw": l.raw })
}

fn build_json(b: &InstalledBuild, c: &Caps) -> Value {
    let facts: serde_json::Map<String, Value> = Cap::ALL.iter().map(|cap| (cap.key().to_string(), fact_json(*cap, &c.get(*cap)))).collect();
    let models: serde_json::Map<String, Value> = c
        .models
        .iter()
        .map(|(id, m)| (id.clone(), json!({ "file": m.file, "asked": m.asked, "why": m.why, "level": level_json(&m.level) })))
        .collect();
    json!({
        "engine": c.engine, "version": b.build.version, "backend": b.build.backend, "root": b.root, "exe": b.server_exe, "exe_sha256": c.exe_sha256,
        "from_record": c.from_record, "recorded": c.recorded, "facts": facts, "raw": c.build.raw, "models": models, "notes": c.notes,
    })
}

fn build_text(b: &InstalledBuild, c: &Caps) -> String {
    let mut s = format!("{} {} {}  {}\n", c.engine.as_str(), b.build.version, b.build.backend.label(), b.root.display());
    let how = if c.from_record { "read from plinth-caps.json" } else { "asked now, nothing written" };
    s.push_str(&format!("  exe SHA-256 {} ({how})\n", c.exe_sha256));
    for cap in Cap::ALL {
        let f = c.get(cap);
        let word = match f.state {
            Tri::Unknown => format!("unknown (Plinth treats it as {})", if cap.unknown_policy().assume { "on" } else { "off" }),
            t => t.word().to_string(),
        };
        s.push_str(&format!("  {:<35} {}\n      {}\n      {}\n", cap.key(), word, cap.label(), caps::sentence_of(cap, &f)));
    }
    for (k, v) in &c.build.raw {
        s.push_str(&format!("  said {k}={v}\n"));
    }
    for (id, m) in &c.models {
        s.push_str(&format!("  model {} ({id}): {}\n", m.file, if m.asked { "the engine answered".to_string() } else { m.why.clone().unwrap_or_else(|| "could not be asked".into()) }));
    }
    for n in &c.notes {
        s.push_str(&format!("  note: {n}\n"));
    }
    s.push('\n');
    s
}
