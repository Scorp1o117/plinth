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
use crate::hardware::{GpuVendor, HardwareFacts};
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
///
/// The folder is one of: the `terminal` tree of a source checkout (`serve/server.py` + `tools/`); the Terminal bundle the
/// official installer unpacks into `<data>/terminal/<release>/` and links as `<data>/terminal/current/` (the bundle itself is
/// the control tree: `bin\`, `serve\`, `tools\`, `python\`); the control folder a scan root names directly; or the `control\`
/// folder of the Strata desktop app's own install (the 0.2.29 setup installs `strata-desktop.exe` beside `control\`, `harness\`,
/// `host\` and `node\`, and that `control\` is the same bundle, issue #124).
pub fn discover_strata_control(root: &Path, explicit: Option<&Path>) -> Option<PathBuf> {
    let ok = |p: &Path| p.join("serve").join("server.py").is_file() && p.join("tools").join("strata_tokenizer.py").is_file();
    if let Some(p) = explicit {
        return ok(p).then(|| p.to_path_buf());
    }
    let d = data_dir(root);
    let mut cands: Vec<PathBuf> = vec![d.join("Strata").join("terminal"), root.join("Strata").join("terminal"), d.join("terminal"), root.join("terminal")];
    // the Terminal bundle: `terminal\current` (the installer's junction) and, when that link could not be made, the newest
    // `terminal\<release>` folder. Both are the control tree itself, so they are tried as they are.
    for base in [d.join("Strata").join("terminal"), d.join("terminal"), root.join("terminal")] {
        cands.push(base.join("current"));
        cands.extend(newest_bundle(&base));
    }
    // the desktop app's own install folder keeps its control bundle at `control\`, not under `terminal\`
    cands.push(root.join("control"));
    cands.push(d.join("control"));
    cands.into_iter().find(|p| ok(p))
}

/// The newest `<base>/<release>` folder of a Terminal install (the highest version a bundle folder name names), or an empty
/// list. Only names that start with a digit count, so `current`, `partial` and a scratch folder are never mistaken for one.
fn newest_bundle(base: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(base) else { return Vec::new() };
    let mut found: Vec<(String, PathBuf)> = rd
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with(|c: char| c.is_ascii_digit()).then(|| (name, e.path()))
        })
        .collect();
    found.sort_by(|a, b| crate::update::issues::compare_versions(&a.0, &b.0).unwrap_or(std::cmp::Ordering::Equal));
    found.pop().map(|(_, p)| p).into_iter().collect()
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

/// The run config's `"vision"` object: the program that reads the model's projector and writes the picture embeddings the
/// engine is handed (`GENI … <file> …`). Strata's own setup writes exactly these keys for the GGUF route, with the reader on
/// the CPU (`"gpu": False`); `exe`, `mmproj` and `model` are read without a default by the control server
/// (`Vision.reader_args`), and the optional `gpu`, `threads`, `max_tokens`, `min_tokens` become the reader's own arguments.
///
/// A section whose files are not there ends the whole start on control 0.1.74.1 and older (there is no text-only fallback), and
/// Plinth refuses such a start itself whatever the control server would do
/// ([`crate::strata::caps_shim::vision_section_fatal`] is the one place that answer lives), so it writes one only when both
/// programs exist, at the plan, at the prepare and again at the launch.
#[derive(Debug, Clone, PartialEq)]
pub struct VisionSection {
    /// `strata-vision.exe`, beside the engine's own executable.
    pub exe: PathBuf,
    /// The projector (`mmproj-*.gguf`).
    pub mmproj: PathBuf,
    /// The trunk the reader pairs the pictures with: the GGUF shard Strata's engine reads as its text model.
    pub model: PathBuf,
    /// `false` is the CPU encoder (Strata's own default): no video memory, the reader's memory is ordinary RAM.
    pub gpu: bool,
    /// The most image tokens one picture may become: 300 on the CPU, the default Strata's setup writes.
    pub max_tokens: u32,
    /// The reader's threads (one per physical core unless set).
    pub threads: u32,
}

impl VisionSection {
    /// The CPU reader Strata's setup writes for the GGUF route: `"gpu": false`, 300 image tokens per picture.
    pub fn cpu(exe: PathBuf, mmproj: PathBuf, model: PathBuf, threads: u32) -> Self {
        Self { exe, mmproj, model, gpu: false, max_tokens: 300, threads }
    }

    /// The section for a prepared start, from the files the prepare kept: `None` when this start reads no images, or when either file
    /// is gone now (a file removed between the prepare and the launch is not written into a run config the server cannot open).
    /// `model` is the trunk Strata's engine reads as its text model.
    pub fn of_prepared(prepared: &Prepared, model: PathBuf) -> Option<Self> {
        let projector = prepared.artifacts.get(VISION_PROJECTOR)?.clone();
        let reader = prepared.artifacts.get(VISION_READER)?.clone();
        (projector.is_file() && reader.is_file()).then(|| Self::cpu(reader, projector, model, crate::hardware::physical_cores()))
    }
}

/// The artifacts a start that reads pictures keeps: the projector and the reader program (`strata-vision.exe`), or, for an engine
/// that opens the file itself, the pack's picture file.
pub const VISION_PROJECTOR: &str = "mmproj";
pub const VISION_READER: &str = "vision_reader";
/// The native pack route's picture file (`Qwen4-35B-A3B-Vision.strata`), pinned by the prepare and named on the command line as
/// `--vision <file>` ([`crate::vision::VisionDecision::InEngine`]).
pub const VISION_PACK: &str = "vision_pack";
/// What a native start that reads pictures keeps besides the picture file: the component folder the control server is pointed at
/// ([`ControlConfig::components_dir`]) and the model name it reads the pack by ([`ControlConfig::family_model_name`], kept as a path so it
/// travels with the other artifacts).
pub const CONTROL_COMPONENTS: &str = "control_components";
pub const CONTROL_FAMILY_NAME: &str = "control_family_model_name";

/// Holds a prepare to the pictures its plan was approved with. `pinned` is the plan's own projector when it pinned one, and
/// `fatal` says whether a run config whose `"vision"` section names a file the control server cannot open ends the whole start
/// ([`crate::strata::caps_shim::vision_section_fatal`], so this file never compares an engine version): then a projector or reader
/// that cannot be used now refuses the start instead of quietly running text only. On success the two files are added to
/// `artifacts` under [`VISION_PROJECTOR`] and [`VISION_READER`]; an engine that opens the picture file itself pins it under
/// [`VISION_PACK`] instead, since neither a reader nor a section exists there.
pub fn check_vision_at_prepare(
    pinned: Option<&Path>,
    fatal: bool,
    decision: &crate::vision::VisionDecision,
    artifacts: &mut BTreeMap<String, PathBuf>,
) -> Result<()> {
    let mut on = |projector: PathBuf, reader: PathBuf| {
        for (what, file) in [("vision projector", &projector), ("picture reader", &reader)] {
            if !file.is_file() {
                return Err(Error::Unsupported(format!(
                    "The {what} {} was there when the plan was made and is gone now. The start is refused instead of running text only: a run config whose vision section names a file the control server cannot open ends the start, and you approved a start with pictures.",
                    file.display()
                )));
            }
        }
        artifacts.insert(VISION_PROJECTOR.to_string(), projector);
        artifacts.insert(VISION_READER.to_string(), reader);
        Ok(())
    };
    match decision {
        crate::vision::VisionDecision::On { projector, reader } => on(projector.clone(), reader.clone()),
        crate::vision::VisionDecision::InEngine { file, .. } => {
            if !file.is_file() {
                return Err(Error::Unsupported(format!(
                    "The pack's picture file {} was there when the plan was made and is gone now. The start is refused instead of running text only, because you approved a start with pictures; put the file back next to the pack, or plan again with pictures off.",
                    file.display()
                )));
            }
            artifacts.insert(VISION_PACK.to_string(), file.clone());
            Ok(())
        }
        crate::vision::VisionDecision::Off(why) => match pinned.filter(|_| fatal) {
            Some(file) => Err(Error::Unsupported(format!(
                "The vision projector {} was there when the plan was made and cannot be used now ({why}). The start is refused instead of running text only: a run config whose vision section names a file the control server cannot open ends the start, and you approved a start with pictures.",
                file.display()
            ))),
            None => Ok(()),
        },
    }
}

/// The draft vocabulary PolyStrata's control folder ships (`terminal/data/draft_vocab.bin`, a raw little-endian list of int32
/// token ids the MTP draft head may propose; docs/models/qwen4.md in the PolyStrata tree). `control_dir` is the build's
/// `terminal` folder ([`PyEnv::control_dir`]), so the file is `data/draft_vocab.bin` inside it. `None` when the folder has none (an
/// older or hand-made control tree): the start then keeps the engine's own full-vocabulary draft head, and nothing is downloaded
/// (issue #135).
pub fn draft_vocab_file(control_dir: &Path) -> Option<PathBuf> {
    let file = control_dir.join("data").join("draft_vocab.bin");
    file.is_file().then_some(file)
}

/// Everything that goes into `strata-run.json` besides host and port.
pub struct ControlConfig {
    pub exe: PathBuf,
    pub args: Vec<String>,
    pub tokenizer: PathBuf,
    /// The name clients see: Plinth's alias for this model.
    pub model_name: String,
    /// The control server's own name for the file, when writing it matters: it derives the build from the run config's
    /// `model_name` and drops `--vision` for a name it does not know, so Strata's GGUF route writes the family key here
    /// (`qwen4-35b-a3b-ud-q4_k_xl`) and Plinth's alias into `"aliases"`.
    pub family_model_name: Option<String>,
    /// The folder the control server is told is its own component folder (`STRATA_COMPONENTS_DIR`, in the child's environment only): a
    /// folder Plinth made for this build, holding the build's own manifest, so the control sees the engine Plinth starts
    /// ([`crate::strata::components`]). `None` leaves the control to its default, which for a Plinth library is no engine at all.
    pub components_dir: Option<PathBuf>,
    /// The picture reader, when this start reads images (Strata's GGUF route, PolyStrata).
    pub vision: Option<VisionSection>,
    /// The cards the control server should let the engine see, in its own `"gpu"` list (nvidia-smi/PCI order): the same set the
    /// launch binds with `CUDA_VISIBLE_DEVICES`, and the keys of the owner's own `START-Strata-*.bat` run config
    /// (`"gpu": [0,1]`, `"layer_split": "auto"`, with no `--gpu`/`--layer-split` in its `args`). Empty when the launch names one card
    /// with the engine's own flag, as it always has.
    pub gpu: Vec<usize>,
    /// The control server's `"layer_split"` value (`"auto"`) when this launch spreads the model over the cards in [`gpu`](Self::gpu).
    /// The control adds `--layer-split auto` itself when the run config asks for it **and** the arguments do not carry it (0.1.77,
    /// `serve/server.py`: `if layer_split_of(cfg) and "--layer-split" not in args`), so writing both is one answer, not two.
    pub layer_split: Option<&'static str>,
    /// `qwen4exp_q4_lite` for Strata (both routes), `qwen4exp` for PolyStrata.
    pub arch: &'static str,
    pub lib_dirs: Vec<PathBuf>,
    pub log_name: &'static str,
    /// The GGUF route sets `mtp: false` as well.
    pub mtp_flag: bool,
    /// The engine's `"drafting"` word and, through [`Drafting::qwen4_mtp_mode`], the run config's `"qwen4_mtp_mode"`. PolyStrata
    /// passes the person's choice, and `Auto` (the engine's own default, and Plinth's) when nothing is set: the file then says
    /// `auto` and never `off`, so the control server adds no `--no-draft` and the engine uses the model's own MTP layer when the
    /// file has one. Only an explicit [`Drafting::Off`] writes the two `off` words that become `--no-draft`. Every other route
    /// builds it as [`Drafting::Off`], the word those run configs have always carried.
    pub drafting: Drafting,
    /// The app's Settings switch "API requests: no thinking unless asked" (`api.thinking_off_by_default`) as this start applies
    /// it (issue #194): `true` writes the run config's level for a request that names none, `false` writes nothing and leaves the
    /// engine's own default standing. The switch only ever turns thinking off, it never turns it on — see [`run_config_json`].
    pub thinking_off: bool,
}

/// The app's Settings switch that decides whether a **start** asks its engine for no thinking (`api.thinking_off_by_default` in
/// `settings.json`): the same value the gateway reads for one request. Read once per launch, so a start made before the person
/// changed the switch keeps the level it was started with (the hint on the Settings page says so).
pub fn thinking_off_by_default() -> bool {
    plinth_runtime::settings::configured_api_thinking_off()
}

fn p(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The JSON text of the run config. The run folder is written as [`RUN_DIR`] and filled in by the
/// supervisor.
fn run_sep() -> &'static str {
    if cfg!(windows) { "\\" } else { "/" }
}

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
        "drafting": c.drafting.as_str(),
        "qwen4_mtp_mode": c.drafting.qwen4_mtp_mode(),
        "log": format!("{RUN_DIR}{}{}", run_sep(), c.log_name),
        "lib_dirs": c.lib_dirs.iter().map(|d| p(d)).collect::<Vec<_>>(),
        "open_browser": false,
    });
    // What a request that says nothing about reasoning gets (issue #194): the app's Settings switch, and only when it is on.
    //
    // Two spellings of one answer, because the two controls Plinth ships read different keys: `reasoning_effort` is the level for
    // requests that name none on control 0.1.77 (`serve/server.py`: `cfg["reasoning_effort"] = qwen4_kind.effort_default(cfg)`,
    // then `Service.config_effort`) and on the PolyStrata control (`serve/server.py:10768`; nothing else there reads a level), and
    // `thinking` is the plain switch older controls read (`serve/qwen4_kind.py`, `_config_level`: `off` becomes `none`). A control
    // that knows one ignores the other, and both say "no thinking", so this is one answer, not two.
    //
    // With the switch off neither key is written and the engine's own default stands. This file used to carry a hard-coded
    // `"thinking": "off"` that no switch could change: it forced thinking off on every start (and did nothing at all on the
    // PolyStrata control, whose `thinking` key is not read), so the switch could neither turn thinking off nor on.
    //
    // A person who wrote `--reasoning-effort <level>` into the extra arguments has said it themselves. The control takes that flag
    // out of the engine's arguments **into this very key** when the config has none (`serve/server_parts/http_api.py`,
    // `lift_reasoning_effort_arg`: the flag is not an engine option and the engine would stop on it), so writing our level as well
    // would overrule the person, and passing the flag ourselves would duplicate it. Nothing is written then: their level stands.
    if c.thinking_off && !extra_args::names_reasoning_effort(&c.args) {
        cfg["thinking"] = json!("off");
        cfg["reasoning_effort"] = json!("none");
    }
    if c.mtp_flag {
        cfg["mtp"] = json!(false);
    }
    if let Some(family) = &c.family_model_name {
        // the server reads the build from this name and keeps `--vision` only for a build it knows
        cfg["model_name"] = json!(family);
        cfg["aliases"] = json!([c.model_name]);
    }
    if !c.gpu.is_empty() {
        // the owner's own run config names the cards here, and the control server sets CUDA_DEVICE_ORDER/CUDA_VISIBLE_DEVICES from it
        cfg["gpu"] = json!(c.gpu);
    }
    if let Some(split) = c.layer_split {
        cfg["layer_split"] = json!(split);
    }
    if let Some(v) = &c.vision {
        cfg["vision"] = json!({
            "exe": p(&v.exe),
            "mmproj": p(&v.mmproj),
            "model": p(&v.model),
            "gpu": v.gpu,
            "max_tokens": v.max_tokens,
            "threads": v.threads,
        });
    }
    serde_json::to_string_pretty(&cfg).expect("json")
}

/// The launch of the control server for one engine run.
pub fn control_spec(engine: EngineId, env: &PyEnv, c: &ControlConfig, port: u16, alias: String) -> LaunchSpec {
    let cfg = format!("{RUN_DIR}{}strata-run.json", run_sep());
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
        env: {
            let mut env = BTreeMap::from([
                ("PYTHONDONTWRITEBYTECODE".to_string(), "1".to_string()),
                ("PYTHONNOUSERSITE".to_string(), "1".to_string()),
                ("PYTHONUTF8".to_string(), "1".to_string()),
            ]);
            if let Some(dir) = &c.components_dir {
                env.insert("STRATA_COMPONENTS_DIR".to_string(), p(dir));
            }
            env
        },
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
    /// The `--kv` word Plinth passes (`int8` for Strata, `fp16` for PolyStrata when nothing is set), or `None` when the person's
    /// own extra arguments already name `--kv`: theirs is on the command line, last, and Plinth writes no second copy.
    pub kv: Option<&'static str>,
    /// Bytes per cached element of the **effective** format (the person's own `--kv` word included), the input of the context
    /// arithmetic and of the fit estimate.
    pub kv_bytes: f64,
    /// `--threads` (PolyStrata): all physical cores unless set.
    pub threads: u32,
    /// `--vram-reserve` / `--vram-reserve-mib`.
    pub vram_reserve_mib: u32,
    /// `--conversation-cache-mib`: `None` writes no flag at all (PolyStrata's own default, which sizes the cache from the RAM
    /// left once the model is loaded, or the person's own flag in their extra arguments, which is the one that runs). Strata
    /// keeps the verified `Some(ConversationCache::Mib(0))`: neither omitting the flag nor `auto` is proven for its control
    /// server, so Plinth keeps its conversation cache off exactly as before.
    pub conversation_cache: Option<ConversationCache>,
    /// `--ram-keep-gib` (Strata GGUF route): the loose share of the free RAM that still leaves the OS its room.
    pub ram_keep_gib: u32,
    /// `--pool-workers` and `--prefill` (Strata GGUF route), the verified values unless set.
    pub pool_workers: u32,
    pub prefill: u32,
}

impl EngineTuning {
    /// The values for one engine: its own default `--kv` word and its own conversation-cache default (PolyStrata writes no
    /// `--conversation-cache-mib` at all when nothing is set, Strata keeps the verified `0`). llama.cpp and Basalt take their own
    /// numbers and never call this.
    pub fn for_engine(engine: EngineId, opts: &LaunchOptions, hw: &HardwareFacts) -> EngineTuning {
        Self::of(engine, opts, hw, default_kv(engine))
    }

    /// [`EngineTuning::for_engine`] with a cache word of the caller's choosing as the fallback.
    pub fn of(engine: EngineId, opts: &LaunchOptions, hw: &HardwareFacts, fallback_kv: &'static str) -> EngineTuning {
        let t = &opts.tuning;
        // The person's own arguments come last on the command line and are the effective ones: a `--kv` of theirs is not written a
        // second time, and its word is what the context arithmetic and the estimate are made with. The same goes for the
        // conversation cache below. Nothing else is overridden this way.
        let kv = if extra_flag_word(&opts.extra_args, "--kv").is_some() { None } else { Some(t.cache_type.map_or(fallback_kv, |c| c.strata_word())) };
        let conversation_cache = if extra_flag_word(&opts.extra_args, "--conversation-cache-mib").is_some() {
            None
        } else {
            match engine {
                // PolyStrata sizes the conversation cache itself when the flag is absent (that is its own default, and the fix for
                // a start that had it turned off): only a value the person set is passed.
                EngineId::Polystrata => t.conversation_cache_mib,
                // Strata keeps the verified `0`: its control server has no `auto` proven for it, and nothing documents what an absent
                // flag does there, so omission is not used in its place.
                _ => Some(t.conversation_cache_mib.unwrap_or(ConversationCache::Mib(0))),
            }
        };
        EngineTuning {
            kv,
            kv_bytes: kv_word_bytes(effective_kv_word(engine, opts)),
            threads: t.threads.filter(|n| *n > 0).unwrap_or_else(crate::hardware::physical_cores),
            vram_reserve_mib: t.vram_reserve_mib.unwrap_or(DEFAULT_VRAM_RESERVE_MIB),
            conversation_cache,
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

/// The Strata or PolyStrata engine's own `--kv` word when nothing is set (Strata passes `int8`, PolyStrata `fp16`). The
/// shared judge ([`crate::kvsupport`]) reads it for every engine that takes a `--kv`.
pub(crate) fn default_kv(engine: EngineId) -> &'static str {
    if engine == EngineId::Polystrata { "fp16" } else { "int8" }
}

/// The `--kv` word a Strata-family launch really uses: the person's own extra argument (last on the command line, so it is the one
/// that runs), else the cache type, else the engine's own default. The context arithmetic is sized with it, and fit reads the same
/// word so a `--kv nvfp4` in the person's arguments is not estimated as f16.
pub fn effective_kv_word<'a>(engine: EngineId, opts: &'a LaunchOptions) -> &'a str {
    extra_flag_word(&opts.extra_args, "--kv").unwrap_or_else(|| opts.tuning.cache_type.map_or(default_kv(engine), |c| c.strata_word()))
}

/// The value `flag` has in a person's own extra arguments, read the way the engine's own parser reads it: `--flag value`, or
/// `--flag=value`, with the last one given being the one that counts. `None` when their list does not name it (or names it with no
/// value at all, which the engine would refuse by itself).
pub fn extra_flag_word<'a>(extra: &'a [String], flag: &str) -> Option<&'a str> {
    let mut out = None;
    let mut i = 0;
    while i < extra.len() {
        let arg = extra[i].as_str();
        match arg.split_once('=') {
            Some((name, value)) if name == flag => out = Some(value),
            _ if arg == flag => {
                if let Some(value) = extra.get(i + 1) {
                    out = Some(value.as_str());
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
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

/// Bytes per cached element for a `--kv` word (the KV estimate's input). The words whose size is known are listed; any other word
/// keeps the f16 figure, which never makes a start look smaller than it is.
pub fn kv_word_bytes(word: &str) -> f64 {
    match word {
        "fp16" => CacheType::F16.bytes_per_element(),
        "int8" | "q8_0" => CacheType::Q8_0.bytes_per_element(),
        "q4_0" => CacheType::Q4_0.bytes_per_element(),
        // `kv_nvfp4_bytes_per_head`: head_dim/2 E2M1 bytes plus head_dim/16 UE4M3 scales, 0.5625 bytes per element per plane
        "nvfp4" | "fp4" => CacheType::Nvfp4.bytes_per_element(),
        _ => CacheType::F16.bytes_per_element(),
    }
}

/// The context of a Strata or PolyStrata start. The user's choice wins; the Low video memory preset keeps its 1024. A Balanced
/// start gets **at least** the verified 1536 tokens, and as much more as fits: what is left of the free video memory after the
/// model's own bytes and the reserve the engine keeps free is spent on conversation memory at the cache type's cost per token
/// (the same KV estimate llama.cpp uses), and the cache may take a quarter of the free RAM at most. It never goes past the
/// model's training length, is rounded down to a multiple of 256, and stays at the verified value without a training length in
/// the file or without a reading of the free video memory. The engine decides whether a context it cannot hold is refused.
///
/// The free video memory is the **total of every card the launch may use** ([`crate::hardware::Devices`], every card of `vendor` by
/// default): a context is `--max-ctx` for the whole engine, so with two cards the engine has both, whether it spreads layers over
/// them or starts on one.
pub fn engine_context(preset: PresetId, opts: &LaunchOptions, model: &ModelFiles, hw: &HardwareFacts, tuning: &EngineTuning, vendor: Option<GpuVendor>) -> u32 {
    engine_context_on(preset, opts, model, hw, tuning, vendor, None)
}

/// [`engine_context`] with the launch's graphics-card plan: the free video memory the conversation memory is sized from is the
/// **effective** set's figure (see [`crate::gpuplan`]), and `None` when the engine picks its own cards — the verified floor then
/// stays instead of a sum being spent as if that card held it. `vendor` is only read when no plan is given.
pub fn engine_context_on(preset: PresetId, opts: &LaunchOptions, model: &ModelFiles, hw: &HardwareFacts, tuning: &EngineTuning, vendor: Option<GpuVendor>, plan: Option<&crate::gpuplan::GpuPlan>) -> u32 {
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
    // Without a reading of the free video memory there is nothing to size the cache from: the verified value stays. The reading is
    // the effective set's ([`crate::gpuplan::GpuMemory`]): unknown when the engine picks its own cards, and never a partial sum.
    let free = match plan {
        Some(p) => p.memory(hw).free_bytes().map(|b| b / MIB),
        None => hw.select_gpus(opts.tuning.devices.as_ref().unwrap_or(&crate::hardware::Devices::Auto), vendor).free_mib(hw),
    };
    let Some(free) = free else { return floor };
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

    /// The JSON text a start with `drafting: off` makes: keys are sorted by serde_json's map, and the run folder is [`RUN_DIR`]
    /// until the supervisor fills it in. The `off` file is the one Plinth wrote before the choice existed, without the hard-coded
    /// `"thinking": "off"` it carried too: that key now follows the app's Settings switch and this start (the switch off) writes
    /// none (issue #194). The default (`auto`) is the same file with two words changed.
    const GOLDEN_OFF: &str = r#"{
  "arch": "qwen4exp",
  "args": [
    "--model",
    "s1.gguf",
    "--max-context",
    "1536"
  ],
  "backend": "cuda",
  "cwd": "{run_dir}",
  "drafting": "off",
  "exe": "D:\\e\\strata-poly.exe",
  "host": "127.0.0.1",
  "lib_dirs": [
    "D:\\e"
  ],
  "log": "{run_dir}{sep}strata-poly.log",
  "model_name": "qwen4",
  "open_browser": false,
  "port": 4242,
  "qwen4_mtp_mode": "off",
  "tokenizer": "D:\\t"
}"#;

    fn poly_config(drafting: Drafting) -> ControlConfig {
        ControlConfig {
            exe: PathBuf::from(r"D:\e\strata-poly.exe"),
            args: vec!["--model".into(), "s1.gguf".into(), "--max-context".into(), "1536".into()],
            tokenizer: PathBuf::from(r"D:\t"),
            model_name: "qwen4".into(),
            family_model_name: None,
            components_dir: None,
            vision: None,
            gpu: Vec::new(),
            layer_split: None,
            arch: "qwen4exp",
            lib_dirs: vec![PathBuf::from(r"D:\e")],
            log_name: "strata-poly.log",
            mtp_flag: false,
            drafting,
            // the app's Settings switch is off in these files: nothing about thinking is written (see the tests that switch it on)
            thinking_off: false,
        }
    }

    #[test]
    fn the_settings_switch_is_the_only_thing_that_writes_a_thinking_level() {
        // issue #194: "API requests: no thinking unless asked" off (the default) writes neither key, so the engine's own default
        // stands. The file used to carry `"thinking": "off"` on every start, which no switch could change.
        let quiet: serde_json::Value = serde_json::from_str(&run_config_json(&poly_config(Drafting::Off), 4242)).unwrap();
        assert!(quiet.get("thinking").is_none() && quiet.get("reasoning_effort").is_none(), "{quiet}");
        // on: the two keys the two shipped controls read, both saying no thinking
        let on = ControlConfig { thinking_off: true, ..poly_config(Drafting::Off) };
        let v: serde_json::Value = serde_json::from_str(&run_config_json(&on, 4242)).unwrap();
        assert_eq!(v["reasoning_effort"], serde_json::json!("none"), "the key control 0.1.77 and the PolyStrata control read: {v}");
        assert_eq!(v["thinking"], serde_json::json!("off"), "the plain switch older controls read: {v}");
        // and the arguments the engine gets are the same either way: the level is a run config key, never an engine flag
        assert_eq!(v["args"], quiet["args"], "{v}");
        assert!(!run_config_json(&on, 4242).contains("--reasoning-effort"), "the flag is not an engine option");
    }

    #[test]
    fn the_persons_own_reasoning_effort_argument_wins_and_is_never_duplicated() {
        // issue #194, point 4: a person who typed `--reasoning-effort <level>` into the extra arguments has decided the level. The
        // Strata control takes that flag out of the engine's arguments into the config's `reasoning_effort` when the config has
        // none (`serve/server_parts/http_api.py`, `lift_reasoning_effort_arg`), so Plinth writes no level of its own: one answer,
        // and one flag.
        for args in [
            vec!["--model".to_string(), "s1.gguf".into(), "--reasoning-effort".into(), "high".into()],
            vec!["--model".to_string(), "s1.gguf".into(), "--reasoning-effort=high".into()],
        ] {
            let c = ControlConfig { thinking_off: true, args: args.clone(), ..poly_config(Drafting::Off) };
            let text = run_config_json(&c, 4242);
            let v: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert!(v.get("reasoning_effort").is_none() && v.get("thinking").is_none(), "the person's level stands: {v}");
            assert_eq!(v["args"], serde_json::json!(args), "their argument is kept once, as they typed it: {v}");
            assert_eq!(args.iter().filter(|a| a.starts_with("--reasoning-effort")).count(), 1, "no second flag: {args:?}");
            // and with the switch off the same: nothing of Plinth's, their flag untouched
            let off = ControlConfig { thinking_off: false, ..c };
            assert_eq!(serde_json::from_str::<serde_json::Value>(&run_config_json(&off, 4242)).unwrap()["args"], serde_json::json!(args));
        }
    }

    #[test]
    fn drafting_off_is_the_same_run_config_byte_for_byte() {
        // issue #135: a start that chooses off keeps the exact file Plinth wrote before the choice existed, so the request
        // `drafting: off` is still the one the PolyStrata control server turns into `--no-draft`. Since 0.1.7 only an explicit
        // choice makes it: the default is auto.
        let got = run_config_json(&poly_config(Drafting::Off), 4242);
        // the golden text is JSON, so a Windows separator is two characters in it (`\\`) and a POSIX one is `/`
        let sep = if run_sep() == "\\" { "\\\\" } else { "/" };
        let want = GOLDEN_OFF.replace("{run_dir}", RUN_DIR).replace("{sep}", sep);
        assert_eq!(got, want);
        // and the two words are the ones the control server reads
        let v: serde_json::Value = serde_json::from_str(&got).unwrap();
        assert_eq!((v["drafting"].as_str(), v["qwen4_mtp_mode"].as_str()), (Some("off"), Some("off")));
    }

    #[test]
    fn the_default_start_asks_for_auto_and_never_forces_the_drafting_off() {
        // the default choice is the engine's own (Drafting::Auto), and a tuning that sets nothing leaves it there
        assert_eq!(Drafting::default(), Drafting::Auto);
        assert_eq!(Tuning::default().drafting, None);
        assert_eq!(Tuning::default().drafting.unwrap_or_default(), Drafting::Auto);
        // so the run config of a start nobody tuned says auto, not off: the control server adds no --no-draft and leaves the
        // model's own MTP layer on (issue #135, owner's rule of 2026-12-10)
        let got = run_config_json(&poly_config(Drafting::default()), 4242);
        let v: serde_json::Value = serde_json::from_str(&got).unwrap();
        assert_eq!((v["drafting"].as_str(), v["qwen4_mtp_mode"].as_str()), (Some("auto"), Some("auto")));
        // the same file Plinth wrote for the old hardcoded word differs in exactly those two keys, and there is no `mtp` key to
        // take the layer out with
        let off: serde_json::Value = serde_json::from_str(&run_config_json(&poly_config(Drafting::Off), 4242)).unwrap();
        let changed: Vec<&str> = off.as_object().unwrap().iter().filter(|(k, val)| v.get(k.as_str()) != Some(val)).map(|(k, _)| k.as_str()).collect();
        assert_eq!(changed, ["drafting", "qwen4_mtp_mode"], "only the two words differ from the off file");
        assert!(v.get("mtp").is_none(), "nothing in the file turns the draft layer off: {v}");
        assert!(!got.contains("--no-draft"), "{got}");
    }

    #[test]
    fn drafting_values_are_the_engines_words_and_only_those_are_accepted() {
        let json = |d| serde_json::from_str::<serde_json::Value>(&run_config_json(&poly_config(d), 1)).unwrap();
        assert_eq!((json(Drafting::Auto)["drafting"].as_str(), json(Drafting::Auto)["qwen4_mtp_mode"].as_str()), (Some("auto"), Some("auto")));
        assert_eq!((json(Drafting::Mtp)["drafting"].as_str(), json(Drafting::Mtp)["qwen4_mtp_mode"].as_str()), (Some("mtp"), Some("on")));
        // every value the type has is one PolyStrata's control server reads (off | auto | mtp); `dflash2` needs a drafter pack
        // Plinth does not manage, so it is not a choice at all, and an unknown word is refused rather than written
        for d in Drafting::ALL {
            assert!(["off", "auto", "mtp"].contains(&d.as_str()));
            assert_eq!(d.as_str().parse::<Drafting>().unwrap(), d);
        }
        assert!("dflash2".parse::<Drafting>().is_err());
        assert!("on".parse::<Drafting>().is_err());
        assert!(serde_json::from_str::<Tuning>(r#"{"drafting":"dflash2"}"#).is_err());
        assert_eq!(serde_json::from_str::<Tuning>(r#"{"drafting":"mtp"}"#).unwrap().drafting, Some(Drafting::Mtp));
    }

    #[test]
    fn the_draft_vocabulary_is_the_control_folders_own_copy_or_nothing() {
        let t = tempfile::tempdir().unwrap();
        let ctl = t.path().join("terminal");
        assert!(draft_vocab_file(&ctl).is_none(), "a folder without data/draft_vocab.bin adds no flag");
        std::fs::create_dir_all(ctl.join("data")).unwrap();
        std::fs::write(ctl.join("data").join("draft_vocab.bin"), b"ids").unwrap();
        assert_eq!(draft_vocab_file(&ctl), Some(ctl.join("data").join("draft_vocab.bin")));
        // the file is looked for under the control folder (`terminal`), never downloaded or looked up elsewhere
        let other = t.path().join("elsewhere");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("draft_vocab.bin"), b"ids").unwrap();
        assert!(draft_vocab_file(&other).is_none());
    }

    #[test]
    fn run_config_has_the_keys_the_control_server_reads() {
        let c = ControlConfig {
            exe: PathBuf::from(r"D:\e\strata-q4-lite.exe"),
            args: vec!["--model".into(), "m".into()],
            tokenizer: PathBuf::from(r"D:\t"),
            model_name: "m".into(),
            family_model_name: None,
            components_dir: None,
            vision: None,
            gpu: Vec::new(),
            layer_split: None,
            arch: "qwen4exp_q4_lite",
            lib_dirs: vec![PathBuf::from(r"D:\e")],
            log_name: "strata.log",
            mtp_flag: true,
            drafting: Drafting::Off,
            thinking_off: false,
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
        assert_eq!(v["log"], format!("D:\\lib\\runs\\r1{}strata.log", run_sep()));
    }

    #[test]
    fn a_multi_card_run_config_names_the_cards_and_the_split_the_owner_s_own_config_names() {
        // `G:\Strata\START-Strata-UD-Abliterated-IQ4_XS.bat` runs a run config with `"gpu": [0, 1]` and `"layer_split": "auto"` and no
        // `--gpu`/`--layer-split` in its `args`: the control server sets CUDA_DEVICE_ORDER/CUDA_VISIBLE_DEVICES from `gpu` and adds
        // `--layer-split auto` because the arguments do not carry it. Plinth writes both keys and the arguments, which is one answer.
        let c = ControlConfig {
            exe: PathBuf::from(r"D:\e\strata.exe"),
            args: vec!["--pack".into(), "p".into(), "--layer-split".into(), "auto".into(), "--gpu".into(), "0,1".into()],
            tokenizer: PathBuf::from(r"D:\t"),
            model_name: "m".into(),
            family_model_name: None,
            components_dir: None,
            vision: None,
            gpu: vec![0, 1],
            layer_split: Some("auto"),
            arch: "qwen4exp_q4_lite",
            lib_dirs: vec![PathBuf::from(r"D:\e")],
            log_name: "strata.log",
            mtp_flag: true,
            drafting: Drafting::Off,
            thinking_off: false,
        };
        let v: serde_json::Value = serde_json::from_str(&run_config_json(&c, 4242)).unwrap();
        assert_eq!(v["gpu"], serde_json::json!([0, 1]), "the card list is the owner's own key: {v}");
        assert_eq!(v["layer_split"], "auto", "{v}");
        assert_eq!(v["args"], serde_json::json!(["--pack", "p", "--layer-split", "auto", "--gpu", "0,1"]), "one answer, not two: {v}");
        // a one-card start writes neither key, so an older control sees the file it has always seen
        let one = ControlConfig { gpu: Vec::new(), layer_split: None, ..c };
        let v: serde_json::Value = serde_json::from_str(&run_config_json(&one, 4242)).unwrap();
        assert!(v.get("gpu").is_none() && v.get("layer_split").is_none(), "{v}");
    }

    #[test]
    fn a_vision_section_is_the_one_the_control_server_reads_and_the_family_name_carries_the_alias() {
        let c = ControlConfig {
            exe: PathBuf::from(r"D:\e\strata.exe"),
            args: vec!["--pack".into(), "p".into(), "--vision".into()],
            tokenizer: PathBuf::from(r"D:\t"),
            model_name: "my alias".into(),
            family_model_name: Some("qwen4-35b-a3b-ud-q4_k_xl".into()),
            components_dir: None,
            vision: Some(VisionSection::cpu(PathBuf::from(r"D:\e\strata-vision.exe"), PathBuf::from(r"D:\m\mmproj-F16.gguf"), PathBuf::from(r"D:\lib\trunk40.gguf"), 8)),
            gpu: Vec::new(),
            layer_split: None,
            arch: "qwen4exp_q4_lite",
            lib_dirs: vec![PathBuf::from(r"D:\e")],
            log_name: "strata.log",
            mtp_flag: true,
            drafting: Drafting::Off,
            thinking_off: false,
        };
        let v: serde_json::Value = serde_json::from_str(&run_config_json(&c, 4242)).unwrap();
        // the build the server derives from the name, with Plinth's alias kept as the name clients can use
        assert_eq!(v["model_name"], "qwen4-35b-a3b-ud-q4_k_xl");
        assert_eq!(v["aliases"], serde_json::json!(["my alias"]));
        // the reader's section: the three keys it dereferences, the CPU encoder and its image limit
        assert_eq!(
            v["vision"],
            serde_json::json!({
                "exe": r"D:\e\strata-vision.exe",
                "mmproj": r"D:\m\mmproj-F16.gguf",
                "model": r"D:\lib\trunk40.gguf",
                "gpu": false,
                "max_tokens": 300,
                "threads": 8,
            })
        );
        assert_eq!(v["args"], serde_json::json!(["--pack", "p", "--vision"]), "the engine's own arguments are untouched");

        // a start without pictures writes neither the section nor the family name
        let plain = ControlConfig { family_model_name: None, vision: None, model_name: "my alias".into(), ..c };
        let v: serde_json::Value = serde_json::from_str(&run_config_json(&plain, 1)).unwrap();
        assert!(v.get("vision").is_none(), "{v}");
        assert_eq!(v["model_name"], "my alias");
        assert!(v.get("aliases").is_none(), "{v}");
    }

    #[test]
    fn spec_runs_the_control_server_offline_without_key() {
        let env = PyEnv { python: PathBuf::from("py.exe"), control_dir: PathBuf::from(r"D:\ctl") };
        let c = ControlConfig {
            exe: PathBuf::from("e.exe"),
            args: vec![],
            tokenizer: PathBuf::from("t"),
            model_name: "m".into(),
            family_model_name: None,
            components_dir: None,
            vision: None,
            gpu: Vec::new(),
            layer_split: None,
            arch: "qwen4exp",
            lib_dirs: vec![],
            log_name: "strata-poly.log",
            mtp_flag: false,
            drafting: Drafting::Off,
            thinking_off: false,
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
        EngineTuning { kv: Some("int8"), kv_bytes: kv_word_bytes("int8"), threads: 8, vram_reserve_mib: DEFAULT_VRAM_RESERVE_MIB, conversation_cache: Some(ConversationCache::Mib(0)), ram_keep_gib: 8, pool_workers: 0, prefill: 256 }
    }

    /// The context is `--max-ctx` for the whole engine, so it is sized from the video memory the launch will really have: one card
    /// of a two-card request is that card's, and an engine that picks its own cards has no figure (the verified floor stays).
    #[test]
    fn the_engine_context_is_sized_from_the_effective_cards_never_from_the_request() {
        use crate::gpuplan::{GpuPlan, GpuMemory, Supported};
        let o = LaunchOptions::default();
        let model = small_model(Some(262_144));
        // plenty of free RAM, so the video memory is what decides the context
        let mut pair = card(Some(14_000), 200);
        pair.gpus.push(crate::hardware::GpuFacts { name: "Second GPU".into(), ..pair.gpus[0].clone() });
        let one = GpuPlan::one_of(crate::hardware::Devices::Auto, Supported::OneDevice { flag: "--device" }, 0, vec![]);
        let ctx_one = engine_context_on(PresetId::Balanced, &o, &model, &pair, &tuning(), Some(GpuVendor::Nvidia), Some(&one));
        // the same request with no plan (the requested set stands in) sees both cards' memory: a longer context
        let ctx_pair = engine_context(PresetId::Balanced, &o, &model, &pair, &tuning(), Some(GpuVendor::Nvidia));
        assert!(ctx_one < ctx_pair, "one card's memory cannot hold the pair's context: {ctx_one} vs {ctx_pair}");
        // the unknown figure of an engine that picks its own cards is the verified floor, not a sum
        let unknown = GpuPlan::engine_chooses(crate::hardware::Devices::Auto, Supported::ChoosesItself, "no device flag", pair.select_gpus(&crate::hardware::Devices::Auto, Some(GpuVendor::Nvidia)), vec![]);
        assert_eq!(unknown.memory(&pair), GpuMemory::Unknown { why: "no device flag".into() });
        assert_eq!(engine_context_on(PresetId::Balanced, &o, &model, &pair, &tuning(), Some(GpuVendor::Nvidia), Some(&unknown)), VERIFIED_CONTEXT);
    }

    #[test]
    fn the_engine_context_is_the_verified_floor_and_grows_to_what_the_card_and_ram_hold() {
        let o = LaunchOptions::default();
        let model = small_model(Some(40_960));
        // a card with room: the whole training length (the old default was the verified 1536 for every PC)
        assert_eq!(engine_context(PresetId::Balanced, &o, &model, &card(Some(14_000), 20), &tuning(), Some(GpuVendor::Nvidia)), 40_960);
        // a card with no room beside the weights: the verified value stays as the floor
        assert_eq!(engine_context(PresetId::Balanced, &o, &model, &card(Some(600), 20), &tuning(), Some(GpuVendor::Nvidia)), VERIFIED_CONTEXT);
        // free RAM caps the conversation memory at a quarter of it
        assert!(engine_context(PresetId::Balanced, &o, &model, &card(Some(14_000), 1), &tuning(), Some(GpuVendor::Nvidia)) < 40_960);
        // nobody can say what is free, or the file has no training length: the verified value
        assert_eq!(engine_context(PresetId::Balanced, &o, &model, &card(None, 20), &tuning(), Some(GpuVendor::Nvidia)), VERIFIED_CONTEXT);
        assert_eq!(engine_context(PresetId::Balanced, &o, &small_model(None), &card(Some(14_000), 20), &tuning(), Some(GpuVendor::Nvidia)), VERIFIED_CONTEXT);
        // a context the person chose wins, the low-video-memory preset keeps its 1024, and it never passes the training length
        let own = LaunchOptions { context: Some(20_000), ..Default::default() };
        assert_eq!(engine_context(PresetId::Balanced, &own, &model, &card(Some(14_000), 20), &tuning(), Some(GpuVendor::Nvidia)), 20_000);
        assert_eq!(engine_context(PresetId::LowVram, &o, &model, &card(Some(14_000), 20), &tuning(), Some(GpuVendor::Nvidia)), 1024);
        let long = small_model(Some(2_048));
        assert_eq!(engine_context(PresetId::Balanced, &o, &long, &card(Some(14_000), 20), &tuning(), Some(GpuVendor::Nvidia)), 2_048);
        // a q8_0 cache holds more tokens than f16 for the same video memory
        let mut q8 = tuning();
        q8.kv = Some("int8");
        let mut f16 = tuning();
        f16.kv = Some("fp16");
        f16.kv_bytes = 2.0;
        let tight = card(Some(2_000), 20);
        assert!(engine_context(PresetId::Balanced, &o, &model, &tight, &q8, Some(GpuVendor::Nvidia)) >= engine_context(PresetId::Balanced, &o, &model, &tight, &f16, Some(GpuVendor::Nvidia)));
    }

    #[test]
    fn the_settings_names_and_defaults_are_the_ones_the_audit_names() {
        // the reserve, the RAM kept and the threads a person can set; empty is Plinth's default
        let hw = card(Some(14_000), 14);
        let t = EngineTuning::for_engine(EngineId::Strata, &LaunchOptions::default(), &hw);
        assert_eq!((t.vram_reserve_mib, t.conversation_cache, t.pool_workers, t.prefill), (512, Some(ConversationCache::Mib(0)), 0, 256));
        assert_eq!(t.threads, crate::hardware::physical_cores());
        // 32 GB installed, 14 GB free: the OS keeps 4.8 GiB, so 9 GiB of the model may stay
        assert_eq!(t.ram_keep_gib, 9);
        // the engine's own default cache type, and the person's wins
        assert_eq!(t.kv, Some("int8"));
        assert_eq!(EngineTuning::for_engine(EngineId::Polystrata, &LaunchOptions::default(), &hw).kv, Some("fp16"));
        // Strata keeps the verified `0`; PolyStrata writes no flag at all, so its engine sizes the cache itself
        assert_eq!(EngineTuning::for_engine(EngineId::Polystrata, &LaunchOptions::default(), &hw).conversation_cache, None);
        let set = LaunchOptions { tuning: Tuning { cache_type: Some(CacheType::Q4_0), vram_reserve_mib: Some(0), conversation_cache_mib: Some(ConversationCache::Mib(2048)), ram_keep_gib: Some(2), pool_workers: Some(1), prefill: Some(512), threads: Some(4), ..Default::default() }, ..Default::default() };
        let t = EngineTuning::for_engine(EngineId::Strata, &set, &hw);
        assert_eq!((t.kv, t.vram_reserve_mib, t.conversation_cache, t.ram_keep_gib, t.pool_workers, t.prefill, t.threads), (Some("q4_0"), 0, Some(ConversationCache::Mib(2048)), 2, 1, 512, 4));
        assert_eq!(t.kv_bytes, CacheType::Q4_0.bytes_per_element());
        // `auto` is a value of its own, passed on as the engine's own word (never written as 0)
        let auto = LaunchOptions { tuning: Tuning { conversation_cache_mib: Some(ConversationCache::Auto), ..Default::default() }, ..Default::default() };
        assert_eq!(EngineTuning::for_engine(EngineId::Polystrata, &auto, &hw).conversation_cache, Some(ConversationCache::Auto));
        assert_eq!(ConversationCache::Auto.word(), "auto");
        assert_eq!(EngineTuning::for_engine(EngineId::Strata, &auto, &hw).conversation_cache, Some(ConversationCache::Auto));
        // the cache type words: llama.cpp's and the Strata engines' spelling of the same formats
        assert_eq!(("q8_0".parse::<CacheType>().unwrap().as_str(), "q8_0".parse::<CacheType>().unwrap().strata_word()), ("q8_0", "int8"));
        assert_eq!(("fp16".parse::<CacheType>().unwrap().as_str(), "F16".parse::<CacheType>().unwrap().strata_word()), ("f16", "fp16"));
        assert_eq!("fp4".parse::<CacheType>().unwrap(), CacheType::Nvfp4);
        assert_eq!((CacheType::Nvfp4.as_str(), CacheType::Nvfp4.strata_word()), ("nvfp4", "nvfp4"));
        assert_eq!(CacheType::Nvfp4.bytes_per_element(), 0.5625);
        assert_eq!(kv_word_bytes("nvfp4"), 0.5625);
        assert!("q5_1".parse::<CacheType>().is_err());
        // and which fields an engine takes, so the screen can hide the rest with a reason
        assert!(Tuning::supported(EngineId::Polystrata, false).contains(&"threads"));
        assert!(!Tuning::supported(EngineId::Strata, false).contains(&"threads"));
        // every engine can be told which cards to use; Basalt takes the conversation cache precision (issue #279) and picks everything else itself
        assert_eq!(Tuning::supported(EngineId::Basalt, false), &["cache_type", "devices"]);
        assert!(Tuning::supported(EngineId::Strata, false).contains(&"devices"));
        let t = Tuning { batch: Some(128), ..Default::default() };
        assert!(t.ignored_warning(EngineId::Strata, false).unwrap().contains("batch"));
        assert!(Tuning { threads: Some(4), ..Default::default() }.ignored_warning(EngineId::Strata, true).is_some());
        assert!(Tuning::default().ignored_warning(EngineId::Basalt, false).is_none());
    }

    #[test]
    fn nvfp4_is_polystratas_format_and_the_other_engines_say_so() {
        assert!(CacheType::Nvfp4.check_for(EngineId::Polystrata).is_ok());
        let e = CacheType::Nvfp4.check_for(EngineId::Strata).unwrap_err();
        assert!(e.contains("nvfp4") && e.contains("PolyStrata") && e.contains("q4_0"), "{e}");
        let e = CacheType::Nvfp4.check_for(EngineId::LlamaCpp).unwrap_err();
        assert!(e.contains("llama.cpp") && e.contains("nvfp4"), "{e}");
        // the formats every engine has are never refused
        for c in [CacheType::F16, CacheType::Q8_0, CacheType::Q4_0] {
            for e in EngineId::ALL {
                assert!(c.check_for(e).is_ok(), "{c:?} for {e:?}");
            }
        }
    }

    #[test]
    fn a_persons_own_kv_and_conversation_cache_arguments_are_the_ones_that_run() {
        let hw = card(Some(14_000), 14);
        let extra = |words: &[&str]| LaunchOptions { extra_args: words.iter().map(|s| s.to_string()).collect(), ..Default::default() };
        // `--kv nvfp4` in their own arguments: Plinth writes no `--kv` of its own, and the estimate uses 0.5625
        let o = extra(&["--kv", "nvfp4"]);
        let t = EngineTuning::for_engine(EngineId::Polystrata, &o, &hw);
        assert_eq!((t.kv, t.kv_bytes), (None, 0.5625));
        assert_eq!(effective_kv_word(EngineId::Polystrata, &o), "nvfp4");
        // the same in `--kv=word` form
        let o = extra(&["--kv=fp4"]);
        assert_eq!(EngineTuning::for_engine(EngineId::Polystrata, &o, &hw).kv, None);
        assert_eq!(EngineTuning::for_engine(EngineId::Polystrata, &o, &hw).kv_bytes, 0.5625);
        // a conversation cache of theirs: no flag from Plinth either
        let o = extra(&["--conversation-cache-mib", "4096"]);
        assert_eq!(EngineTuning::for_engine(EngineId::Polystrata, &o, &hw).conversation_cache, None);
        assert_eq!(EngineTuning::for_engine(EngineId::Strata, &o, &hw).conversation_cache, None);
        // other arguments change nothing
        let o = extra(&["--seed", "7"]);
        let t = EngineTuning::for_engine(EngineId::Polystrata, &o, &hw);
        assert_eq!((t.kv, t.conversation_cache), (Some("fp16"), None));
        // the last word given is the one the engine keeps
        let o = extra(&["--kv", "q4_0", "--kv", "nvfp4"]);
        assert_eq!(effective_kv_word(EngineId::Polystrata, &o), "nvfp4");
        // a `--kv` with no value at all is left to the engine to refuse
        let o = extra(&["--kv"]);
        assert_eq!(effective_kv_word(EngineId::Polystrata, &o), "fp16");
    }
}
