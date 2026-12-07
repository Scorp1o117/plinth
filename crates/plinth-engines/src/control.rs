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
use crate::hardware::HardwareFacts;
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

/// The context both engines were verified with. It is the least a Balanced start gets.
pub const VERIFIED_CONTEXT: u32 = 1536;

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

/// Video memory the engines leave free by default. The verified runs passed 1536 MiB; llama.cpp gets by with 256 to 768 MiB of
/// margin beside its own compute buffer, so a third of the old value is kept free here, and `vram_reserve_mib` changes it.
pub const DEFAULT_VRAM_RESERVE_MIB: u32 = 512;

/// How much of the model the Strata GGUF route keeps in RAM when nothing else says: what the verified run passed.
pub const VERIFIED_RAM_KEEP_GIB: u32 = 8;
/// Never tell the engine to keep less than this much of the model in RAM, however full the PC is.
pub const RAM_KEEP_FLOOR_GIB: u32 = 1;

/// The RAM the operating system and the other programs are left with when the engine is told how much of the model to keep:
/// the larger of 3 GiB and 15 % of the installed RAM, at most 12 GiB (the same rule as the hub estimator's usable RAM).
/// Above that share, a bigger `--ram-keep-gib` would take the room Windows needs to keep the PC responsive.
pub fn os_ram_reserve_bytes(total_ram_bytes: u64) -> u64 {
    (total_ram_bytes * 15 / 100).clamp(3 * GIB, 12 * GIB)
}

/// Everything a Strata-family start passes to its engine, each value from the person's tuning or from Plinth's default. A
/// missing setting is never a fixed number from a past test run: the default is worked out from this PC.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EngineTuning {
    /// The `--kv` word (`int8` for Strata, `fp16` for PolyStrata when nothing is set).
    pub kv: &'static str,
    /// Bytes per cached element for that word, the input of the context arithmetic.
    pub kv_bytes: f64,
    /// `--threads` (PolyStrata): all physical cores unless set.
    pub threads: u32,
    /// `--vram-reserve` / `--vram-reserve-mib`.
    pub vram_reserve_mib: u32,
    /// `--conversation-cache-mib`: 0 keeps the conversation cache off, as the verified run passed it. The engine can size the
    /// cache itself when the flag is absent, but nothing documents that for this build on Windows, so Plinth keeps it off.
    pub conversation_cache_mib: u32,
    /// `--ram-keep-gib` (Strata GGUF route): the loose share of the free RAM that still leaves the OS its room.
    pub ram_keep_gib: u32,
    /// `--pool-workers` and `--prefill` (Strata GGUF route), the verified values unless set.
    pub pool_workers: u32,
    pub prefill: u32,
}

impl EngineTuning {
    /// The values for one engine. `strata_native` is only needed to say what "Plinth's default" is for the cache type; the
    /// Strata engines take `--kv fp16|int8`, llama.cpp and Basalt take their own numbers and never call this.
    pub fn for_engine(engine: EngineId, opts: &LaunchOptions, hw: &HardwareFacts) -> EngineTuning {
        let default_kv = if engine == EngineId::Polystrata { "fp16" } else { "int8" };
        Self::of(opts, hw, default_kv)
    }

    /// [`EngineTuning::for_engine`] with the engine's own default cache word.
    pub fn of(opts: &LaunchOptions, hw: &HardwareFacts, default_kv: &'static str) -> EngineTuning {
        let t = &opts.tuning;
        let kv = t.cache_type.map_or(default_kv, |c| c.strata_word());
        EngineTuning {
            kv,
            kv_bytes: kv_word_bytes(kv),
            threads: t.threads.filter(|n| *n > 0).unwrap_or_else(crate::hardware::physical_cores),
            vram_reserve_mib: t.vram_reserve_mib.unwrap_or(DEFAULT_VRAM_RESERVE_MIB),
            conversation_cache_mib: t.conversation_cache_mib.unwrap_or(0),
            ram_keep_gib: t.ram_keep_gib.map_or_else(|| ram_keep_gib(hw), |n| n),
            pool_workers: t.pool_workers.unwrap_or(0),
            prefill: t.prefill.unwrap_or(256),
        }
    }

    /// The `--kv` word for a cache type, else the engine's own default.
    pub fn kv_word(opts: &LaunchOptions, default: &'static str) -> &'static str {
        opts.tuning.cache_type.map_or(default, |c| c.strata_word())
    }
}

/// `--ram-keep-gib` when nothing is set: the free RAM less the room the OS keeps, in whole GiB, never below
/// [`RAM_KEEP_FLOOR_GIB`]; the verified 8 GiB when a free-RAM reading is not available. On this PC that is about what the
/// verified run used; on a big PC it is the share the engine can actually hold.
pub fn ram_keep_gib(hw: &HardwareFacts) -> u32 {
    match hw.ram_free_bytes {
        Some(free) => {
            let keep = free.saturating_sub(os_ram_reserve_bytes(hw.ram_total_bytes)) / GIB;
            u32::try_from(keep).unwrap_or(u32::MAX).max(RAM_KEEP_FLOOR_GIB)
        }
        None => VERIFIED_RAM_KEEP_GIB,
    }
}

/// Bytes per cached element for a `--kv` word (the KV estimate's input).
pub fn kv_word_bytes(word: &str) -> f64 {
    match word {
        "fp16" => CacheType::F16.bytes_per_element(),
        "int8" => CacheType::Q8_0.bytes_per_element(),
        "q4_0" => CacheType::Q4_0.bytes_per_element(),
        _ => CacheType::F16.bytes_per_element(),
    }
}

/// The context of a Strata or PolyStrata start. The user's choice wins; the Low video memory preset keeps its 1024. A Balanced
/// start gets **at least** the verified 1536 tokens, and as much more as fits: what is left of the free video memory after the
/// model's own bytes and the reserve the engine keeps free is spent on conversation memory at the cache type's cost per token
/// (the same KV estimate llama.cpp uses), and the cache may take a quarter of the free RAM at most. It never goes past the
/// model's training length, is rounded down to a multiple of 256, and stays at the verified value without a training length in
/// the file or without a reading of the free video memory. The engine decides whether a context it cannot hold is refused.
pub fn engine_context(preset: PresetId, opts: &LaunchOptions, model: &ModelFiles, hw: &HardwareFacts, tuning: &EngineTuning) -> u32 {
    if let Some(c) = opts.context {
        return c;
    }
    if preset == PresetId::LowVram {
        return 1024;
    }
    let Some(train) = model.facts.context_length.and_then(|c| u32::try_from(c).ok()) else { return VERIFIED_CONTEXT };
    let floor = VERIFIED_CONTEXT.min(train);
    let per_token = crate::llama_cpp::kv_bytes_per_token(&model.facts, tuning.kv_bytes);
    if per_token <= 0.0 {
        return floor;
    }
    // Without a reading of the free video memory there is nothing to size the cache from: the verified value stays.
    let Some(free) = hw.primary_gpu().and_then(|g| g.vram_free_mib) else { return floor };
    let weights_mib = model.total_bytes.div_ceil(MIB);
    let spare = free.saturating_sub(weights_mib).saturating_sub(u64::from(tuning.vram_reserve_mib));
    let mut ctx = (u64::from(floor) + (spare as f64 * MIB as f64 / per_token) as u64).min(u64::from(train));
    if let Some(free_ram) = hw.ram_free_bytes {
        // a quarter of the free RAM at most for the conversation memory: the weights are mapped and need not be free
        let ram_ctx = ((free_ram / 4) as f64 / per_token) as u64;
        ctx = ctx.min(ram_ctx);
    }
    let rounded = (ctx / 256 * 256).min(u64::from(train));
    (rounded as u32).max(floor)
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

    fn small_model(train: Option<u32>) -> ModelFiles {
        ModelFiles {
            name: "m".into(),
            shards: vec![],
            total_bytes: 700 << 20,
            facts: crate::gguf::GgufFacts {
                architecture: Some("qwen3".into()),
                block_count: Some(28),
                context_length: train.map(u64::from),
                head_count: Some(16),
                head_count_kv: Some(8),
                key_length: Some(128),
                ..Default::default()
            },
            companions: vec![],
        }
    }

    fn card(free_mib: Option<u64>, ram_free_gib: u64) -> HardwareFacts {
        let gpu = crate::hardware::GpuFacts {
            name: "Test GPU".into(),
            vendor: crate::hardware::GpuVendor::Nvidia,
            vram_total_mib: 16303,
            vram_free_mib: free_mib,
            compute_capability: Some((12, 0)),
            driver_version: None,
        };
        HardwareFacts { gpus: vec![gpu], ram_total_bytes: 32 << 30, ram_free_bytes: Some(ram_free_gib << 30) }
    }

    fn tuning() -> EngineTuning {
        EngineTuning { kv: "int8", kv_bytes: kv_word_bytes("int8"), threads: 8, vram_reserve_mib: DEFAULT_VRAM_RESERVE_MIB, conversation_cache_mib: 0, ram_keep_gib: 8, pool_workers: 0, prefill: 256 }
    }

    #[test]
    fn the_engine_context_is_the_verified_floor_and_grows_to_what_the_card_and_ram_hold() {
        let o = LaunchOptions::default();
        let model = small_model(Some(40_960));
        // a card with room: the whole training length (the old default was the verified 1536 for every PC)
        assert_eq!(engine_context(PresetId::Balanced, &o, &model, &card(Some(14_000), 20), &tuning()), 40_960);
        // a card with no room beside the weights: the verified value stays as the floor
        assert_eq!(engine_context(PresetId::Balanced, &o, &model, &card(Some(600), 20), &tuning()), VERIFIED_CONTEXT);
        // free RAM caps the conversation memory at a quarter of it
        assert!(engine_context(PresetId::Balanced, &o, &model, &card(Some(14_000), 1), &tuning()) < 40_960);
        // nobody can say what is free, or the file has no training length: the verified value
        assert_eq!(engine_context(PresetId::Balanced, &o, &model, &card(None, 20), &tuning()), VERIFIED_CONTEXT);
        assert_eq!(engine_context(PresetId::Balanced, &o, &small_model(None), &card(Some(14_000), 20), &tuning()), VERIFIED_CONTEXT);
        // a context the person chose wins, the low-video-memory preset keeps its 1024, and it never passes the training length
        let own = LaunchOptions { context: Some(20_000), ..Default::default() };
        assert_eq!(engine_context(PresetId::Balanced, &own, &model, &card(Some(14_000), 20), &tuning()), 20_000);
        assert_eq!(engine_context(PresetId::LowVram, &o, &model, &card(Some(14_000), 20), &tuning()), 1024);
        let long = small_model(Some(2_048));
        assert_eq!(engine_context(PresetId::Balanced, &o, &long, &card(Some(14_000), 20), &tuning()), 2_048);
        // a q8_0 cache holds more tokens than f16 for the same video memory
        let mut q8 = tuning();
        q8.kv = "int8";
        let mut f16 = tuning();
        f16.kv = "fp16";
        f16.kv_bytes = 2.0;
        let tight = card(Some(2_000), 20);
        assert!(engine_context(PresetId::Balanced, &o, &model, &tight, &q8) >= engine_context(PresetId::Balanced, &o, &model, &tight, &f16));
    }

    #[test]
    fn the_settings_names_and_defaults_are_the_ones_the_audit_names() {
        // the reserve, the RAM kept and the threads a person can set; empty is Plinth's default
        let hw = card(Some(14_000), 14);
        let t = EngineTuning::for_engine(EngineId::Strata, &LaunchOptions::default(), &hw);
        assert_eq!((t.vram_reserve_mib, t.conversation_cache_mib, t.pool_workers, t.prefill), (512, 0, 0, 256));
        assert_eq!(t.threads, crate::hardware::physical_cores());
        // 32 GB installed, 14 GB free: the OS keeps 4.8 GiB, so 9 GiB of the model may stay
        assert_eq!(t.ram_keep_gib, 9);
        // the engine's own default cache type, and the person's wins
        assert_eq!(t.kv, "int8");
        assert_eq!(EngineTuning::for_engine(EngineId::Polystrata, &LaunchOptions::default(), &hw).kv, "fp16");
        let set = LaunchOptions { tuning: Tuning { cache_type: Some(CacheType::Q4_0), vram_reserve_mib: Some(0), conversation_cache_mib: Some(2048), ram_keep_gib: Some(2), pool_workers: Some(1), prefill: Some(512), threads: Some(4), ..Default::default() }, ..Default::default() };
        let t = EngineTuning::for_engine(EngineId::Strata, &set, &hw);
        assert_eq!((t.kv, t.vram_reserve_mib, t.conversation_cache_mib, t.ram_keep_gib, t.pool_workers, t.prefill, t.threads), ("q4_0", 0, 2048, 2, 1, 512, 4));
        assert_eq!(t.kv_bytes, CacheType::Q4_0.bytes_per_element());
        // the cache type words: llama.cpp's and the Strata engines' spelling of the same three
        assert_eq!(("q8_0".parse::<CacheType>().unwrap().as_str(), "q8_0".parse::<CacheType>().unwrap().strata_word()), ("q8_0", "int8"));
        assert_eq!(("fp16".parse::<CacheType>().unwrap().as_str(), "F16".parse::<CacheType>().unwrap().strata_word()), ("f16", "fp16"));
        assert!("q5_1".parse::<CacheType>().is_err());
        // and which fields an engine takes, so the screen can hide the rest with a reason
        assert!(Tuning::supported(EngineId::Polystrata, false).contains(&"threads"));
        assert!(!Tuning::supported(EngineId::Strata, false).contains(&"threads"));
        assert_eq!(Tuning::supported(EngineId::Basalt, false).len(), 0);
        let t = Tuning { batch: Some(128), ..Default::default() };
        assert!(t.ignored_warning(EngineId::Strata, false).unwrap().contains("batch"));
        assert!(Tuning { threads: Some(4), ..Default::default() }.ignored_warning(EngineId::Strata, true).is_some());
        assert!(Tuning::default().ignored_warning(EngineId::Basalt, false).is_none());
    }
}
