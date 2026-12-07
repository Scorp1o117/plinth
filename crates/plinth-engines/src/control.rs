//! What Strata and PolyStrata share: both are started through the Python control server of the
//! Strata project (`terminal/serve/server.py --engine strata --config <run folder>/strata-run.json`),
//! which launches the native engine and serves the OpenAI-style HTTP API.
//!
//! Python (a virtual environment, which cannot be moved by linking files) and the control tree
//! are recorded in the build by absolute path and used where they are; nothing is copied or
//! written into them (`PYTHONDONTWRITEBYTECODE=1`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::derived;
use crate::engine_build::find_venv_python;
use crate::error::{Error, Result};
use crate::types::*;

/// Python and the control server tree of one build.
#[derive(Debug, Clone)]
pub struct PyEnv {
    pub python: PathBuf,
    /// The `terminal` folder: holds `serve/server.py` and `tools/`.
    pub control_dir: PathBuf,
}

impl PyEnv {
    pub fn server_py(&self) -> PathBuf {
        self.control_dir.join("serve").join("server.py")
    }

    pub fn tools_dir(&self) -> PathBuf {
        self.control_dir.join("tools")
    }

    /// Reads the two components from an installed build; says what is missing in plain words.
    pub fn from_build(b: &InstalledBuild) -> Result<PyEnv> {
        let get = |k: &str, what: &str| -> Result<PathBuf> {
            let p = b.components.get(k).ok_or_else(|| {
                Error::Unsupported(format!("The {} build in {} has no {what} recorded; import it again with the --python and --control options.", b.build.engine.label(), b.root.display()))
            })?;
            if !p.exists() {
                return Err(Error::Unsupported(format!("The {what} of the {} build is missing: {}", b.build.engine.label(), p.display())));
            }
            Ok(p.clone())
        };
        Ok(PyEnv { python: get("python", "Python interpreter")?, control_dir: get("control_dir", "control server folder")? })
    }
}

/// The data folder of a scan root: `<root>/data` when it exists, else the root itself.
pub fn data_dir(root: &Path) -> PathBuf {
    let d = root.join("data");
    if d.is_dir() {
        d
    } else {
        root.to_path_buf()
    }
}

/// A Python that can run the control server, found below `root` or given explicitly.
pub fn discover_python(root: &Path, explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return p.is_file().then(|| p.to_path_buf());
    }
    find_venv_python(root)
}

/// The Strata control folder (`terminal`), found at the places the project puts it.
pub fn discover_strata_control(root: &Path, explicit: Option<&Path>) -> Option<PathBuf> {
    let ok = |p: &Path| p.join("serve").join("server.py").is_file() && p.join("tools").join("strata_tokenizer.py").is_file();
    if let Some(p) = explicit {
        return ok(p).then(|| p.to_path_buf());
    }
    let d = data_dir(root);
    [d.join("Strata").join("terminal"), root.join("Strata").join("terminal"), d.join("terminal"), root.join("terminal")].into_iter().find(|p| ok(p))
}

/// `(product_version, control_version)` from the release file next to the control folder.
pub fn release_versions(release_json: &Path) -> Option<(String, String)> {
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(release_json).ok()?).ok()?;
    if let Some(p) = v.get("product_version").and_then(|x| x.as_str()) {
        return Some((p.to_string(), v.get("control_version").and_then(|x| x.as_str()).unwrap_or("").to_string()));
    }
    // the control bundle Plinth installs carries `BUNDLE.json` instead of a docs/data/release.json
    (v.get("component")?.as_str()? == "strata-control").then(|| (v.get("version").and_then(|x| x.as_str()).unwrap_or("").to_string(), String::new())).filter(|(p, _)| !p.is_empty())
}

/// The release file of a Strata checkout: `<terminal>/../docs/data/release.json`.
pub fn find_release_json(control_dir: &Path) -> Option<PathBuf> {
    let parent = control_dir.parent()?;
    [parent.join("docs").join("data").join("release.json"), control_dir.join("docs").join("data").join("release.json"), control_dir.join("BUNDLE.json")].into_iter().find(|p| p.is_file())
}

/// SHA-256 of tool files in `<control>/tools`, in the order of `names`.
pub fn tool_shas(control_dir: &Path, names: &[&str]) -> Result<Vec<(String, String)>> {
    derived::hash_files(&control_dir.join("tools"), names)
}

/// Everything that goes into `strata-run.json` besides host and port.
pub struct ControlConfig {
    pub exe: PathBuf,
    pub args: Vec<String>,
    pub tokenizer: PathBuf,
    pub model_name: String,
    /// `qwen4exp_q4_lite` for Strata (both routes), `qwen4exp` for PolyStrata.
    pub arch: &'static str,
    pub lib_dirs: Vec<PathBuf>,
    pub log_name: &'static str,
    /// The GGUF route sets `mtp: false` as well.
    pub mtp_flag: bool,
}

fn p(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The JSON text of the run config. The run folder is written as [`RUN_DIR`] and filled in by the
/// supervisor.
pub fn run_config_json(c: &ControlConfig, port: u16) -> String {
    let mut cfg = json!({
        "exe": p(&c.exe),
        "args": c.args,
        "cwd": RUN_DIR,
        "tokenizer": p(&c.tokenizer),
        "model_name": c.model_name,
        "arch": c.arch,
        "backend": "cuda",
        "host": "127.0.0.1",
        "port": port,
        "drafting": "off",
        "qwen4_mtp_mode": "off",
        "thinking": "off",
        "log": format!("{RUN_DIR}\\{}", c.log_name),
        "lib_dirs": c.lib_dirs.iter().map(|d| p(d)).collect::<Vec<_>>(),
        "open_browser": false,
    });
    if c.mtp_flag {
        cfg["mtp"] = json!(false);
    }
    serde_json::to_string_pretty(&cfg).expect("json")
}

/// The launch of the control server for one engine run.
pub fn control_spec(engine: EngineId, env: &PyEnv, c: &ControlConfig, port: u16, alias: String) -> LaunchSpec {
    let cfg = format!("{RUN_DIR}\\strata-run.json");
    LaunchSpec {
        engine,
        command: env.python.clone(),
        args: vec![
            p(&env.server_py()),
            "--engine".into(),
            "strata".into(),
            "--config".into(),
            cfg,
            "--host".into(),
            "127.0.0.1".into(),
            "--port".into(),
            port.to_string(),
            "--offline".into(),
            "--no-api-key".into(),
        ],
        env: BTreeMap::from([
            ("PYTHONDONTWRITEBYTECODE".to_string(), "1".to_string()),
            ("PYTHONNOUSERSITE".to_string(), "1".to_string()),
            ("PYTHONUTF8".to_string(), "1".to_string()),
        ]),
        cwd: PathBuf::from(RUN_DIR),
        endpoint: Endpoint { port, health_path: "/health".into(), alias },
        files: vec![SpecFile { name: "strata-run.json".into(), contents: run_config_json(c, port) }],
    }
}

/// The context and presets the prototype verified (shared by Strata and PolyStrata).
pub fn presets() -> Vec<Preset> {
    vec![
        Preset {
            id: PresetId::Balanced,
            label: "Verified settings".into(),
            summary: "The settings the engine was proven with on a 16 GB graphics card: a conversation length of about 1,500 tokens.".into(),
        },
        Preset {
            id: PresetId::LowVram,
            label: "Shorter conversation".into(),
            summary: "Same settings with a conversation length of 1,024 tokens, which needs a little less video memory.".into(),
        },
    ]
}

/// Context length for a preset: the verified one, or the user's choice.
pub fn context_for(preset: PresetId, opts: &LaunchOptions, balanced: u32) -> u32 {
    opts.context.unwrap_or(match preset {
        PresetId::LowVram => 1024,
        _ => balanced,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_config_has_the_keys_the_control_server_reads() {
        let c = ControlConfig {
            exe: PathBuf::from(r"D:\e\strata-q4-lite.exe"),
            args: vec!["--model".into(), "m".into()],
            tokenizer: PathBuf::from(r"D:\t"),
            model_name: "m".into(),
            arch: "qwen4exp_q4_lite",
            lib_dirs: vec![PathBuf::from(r"D:\e")],
            log_name: "strata.log",
            mtp_flag: true,
        };
        let v: serde_json::Value = serde_json::from_str(&run_config_json(&c, 4242)).unwrap();
        assert_eq!(v["port"], 4242);
        assert_eq!(v["host"], "127.0.0.1");
        assert_eq!(v["arch"], "qwen4exp_q4_lite");
        assert_eq!(v["drafting"], "off");
        assert_eq!(v["mtp"], false);
        assert_eq!(v["open_browser"], false);
        assert_eq!(v["exe"], r"D:\e\strata-q4-lite.exe");
        assert_eq!(v["cwd"], RUN_DIR);
        // after the run folder is filled in the JSON still parses and the path is intact
        let spec = LaunchSpec {
            engine: EngineId::Strata,
            command: PathBuf::from("python"),
            args: vec![],
            env: Default::default(),
            cwd: PathBuf::from(RUN_DIR),
            endpoint: Endpoint { port: 1, health_path: "/health".into(), alias: "a".into() },
            files: vec![SpecFile { name: "strata-run.json".into(), contents: run_config_json(&c, 1) }],
        }
        .resolve(Path::new(r"D:\lib\runs\r1"));
        let v: serde_json::Value = serde_json::from_str(&spec.files[0].contents).unwrap();
        assert_eq!(v["cwd"], r"D:\lib\runs\r1");
        assert_eq!(v["log"], r"D:\lib\runs\r1\strata.log");
    }

    #[test]
    fn spec_runs_the_control_server_offline_without_key() {
        let env = PyEnv { python: PathBuf::from("py.exe"), control_dir: PathBuf::from(r"D:\ctl") };
        let c = ControlConfig {
            exe: PathBuf::from("e.exe"),
            args: vec![],
            tokenizer: PathBuf::from("t"),
            model_name: "m".into(),
            arch: "qwen4exp",
            lib_dirs: vec![],
            log_name: "strata-poly.log",
            mtp_flag: false,
        };
        let s = control_spec(EngineId::Polystrata, &env, &c, 5555, "alias".into());
        assert_eq!(s.command, PathBuf::from("py.exe"));
        assert!(s.args[0].ends_with(r"serve\server.py") || s.args[0].ends_with("serve/server.py"));
        for want in ["--engine", "strata", "--offline", "--no-api-key", "5555"] {
            assert!(s.args.iter().any(|a| a == want), "{want} missing in {:?}", s.args);
        }
        assert_eq!(s.env["PYTHONDONTWRITEBYTECODE"], "1");
        assert_eq!(s.endpoint.health_path, "/health");
        assert!(s.args.iter().any(|a| a.starts_with(RUN_DIR)));
    }

    #[test]
    fn context_follows_preset_unless_the_user_chose() {
        let o = LaunchOptions::default();
        assert_eq!(context_for(PresetId::Balanced, &o, 1536), 1536);
        assert_eq!(context_for(PresetId::LowVram, &o, 1536), 1024);
        assert_eq!(context_for(PresetId::LowVram, &LaunchOptions { context: Some(900), ..o }, 1536), 900);
    }
}
