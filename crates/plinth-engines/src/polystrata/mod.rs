//! PolyStrata adapter: `strata-poly.exe` reads the two UD-Q4_K_XL GGUF shards of Qwen4-35B-A3B
//! (SC117) directly. The only derived file is the tokenizer folder, which the Strata tokenizer
//! converter makes from the GGUF; it is adopted from an earlier build and stamped (see
//! [`PolyStrataAdapter::adopt_tokenizer`]). Verified only with that model.
//!
//! The engine build is accepted only when `strata-poly.exe` is the pinned file (size and
//! SHA-256), `BUILD.json` says CUDA 13, the three CUDA DLLs are next to it, and the control
//! server tree is the PolyStrata fork (its `server.py` mentions `strata-poly`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use plinth_core::fingerprint::{Inputs, SourceInput, Status};
use plinth_core::hash::sha256_file;
use serde_json::Value;

use crate::adapter::{EngineAdapter, Progress};
use crate::control::{self, ControlConfig, PyEnv};
use crate::convert::{self, Accept, Job, Step};
use crate::derived::{self, AdoptReport, OutFile, Ready};
use crate::download::Downloader;
use crate::install;
use crate::engine_build::{self, BuildMeta, LinkItem};
use crate::error::{Error, Result};
use crate::hardware::HardwareFacts;
use crate::library::Library;
use crate::model_digest;
use crate::qwen4::{self, Gate, GGUF_SHARDS};
use crate::supervisor::free_port;
use crate::types::*;

pub mod bridge;

const WHAT: &str = "the UD-Q4_K_XL GGUF files, read directly";
/// The gate is informational for the memory figures: a shortfall is a warning, never `Unsupported`, because the free-memory
/// check at start and the engine itself decide whether the model runs (audit rows 6 and 7). The driver is still a refusal
/// (`check_advisory`), and the verified run's numbers stay in the reasons.
pub(crate) const GATE: Gate = Gate {
    engine: "PolyStrata",
    // PolyStrata v0.2.20-poly.12 ships a Windows CUDA 13 package and five HIP packages (RDNA 1 to 4 and an integrated
    // one) — but no CUDA 12 package, so Pascal and Volta are listed without one (see `Gate::evaluate`).
    packages: &[
        (Backend::Cuda13, Some((580, 0))),
        (Backend::HipRdna1, None),
        (Backend::HipRdna2, None),
        (Backend::HipRdna3, None),
        (Backend::HipRdna4, None),
        (Backend::HipIgpu, None),
    ],
    cards: &[],
    cards_label: "",
};

/// One `strata-poly.exe` as the release ships it: the variant, its size, its SHA-256 and the `family` its `BUILD.json`
/// names (`None` for the CUDA package, which names `cuda: "13.0"` instead).
///
/// Measured here from the v0.2.20-poly.12 Windows archives themselves, whose own SHA-256 was checked against the
/// release notes before unpacking. The five HIP packages carry a different executable each: the kernels are compiled
/// per `gfx` family, and the exe is the part that differs.
struct ExePin {
    backend: Backend,
    size: u64,
    sha256: &'static str,
    family: Option<&'static str>,
}

const EXE_PINS: &[ExePin] = &[
    ExePin { backend: Backend::Cuda13, size: 158_774_784, sha256: "9aed3c19c5b73eeabc1943f3353740200a90fc6ea2aa4d06eff483fbeb8277d7", family: None },
    ExePin { backend: Backend::HipRdna1, size: 48_585_216, sha256: "3cfae76e35d5aa04be9b3c835e7b9166406fda90eba0991c36c4179b62d6b5e0", family: Some("rdna1") },
    ExePin { backend: Backend::HipRdna2, size: 63_106_048, sha256: "fcf57bde94ae512d31d1d2d0c2a8a39272143d0175f8e6f995cd3d148807f00a", family: Some("rdna2") },
    ExePin { backend: Backend::HipRdna3, size: 88_735_232, sha256: "d33244395b40ef30f1ade5fbd482aa7fc375e988a016ba0c35d0586b1c63601e", family: Some("rdna3") },
    ExePin { backend: Backend::HipRdna4, size: 49_134_080, sha256: "4a9cb231aea7e01061d1e480dea50d1c01fcf5ada28b01465d94fb5f199c8188", family: Some("rdna4") },
    ExePin { backend: Backend::HipIgpu, size: 47_533_056, sha256: "1765d41ba95fad45ecb792db9456543bb5801aacb121b5ec326f3cfd2ff27e9e", family: Some("igpu") },
];

/// The CUDA 13 runtime DLLs the CUDA package needs beside its executable (it ships none of its own).
pub(crate) const CUDA_DLLS: [&str; 3] = ["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll"];

/// The CUDA 13 runtime `.so`s the Linux CUDA package needs beside its executable.
pub(crate) const CUDA_SOS: [&str; 3] = ["libcudart.so.13", "libcublas.so.13", "libcublasLt.so.13"];

/// The runtime files a CUDA PolyStrata folder must hold beside its executable on this platform.
pub(crate) fn cuda_predecessor_files() -> Vec<&'static str> {
    if cfg!(target_os = "linux") { CUDA_SOS.to_vec() } else { CUDA_DLLS.to_vec() }
}

/// The pinned Linux CUDA 13 `strata-poly` (165,215,792 bytes, measured from the
/// `v0.2.20-poly.12` Linux tarball whose own SHA-256 matches the pin in [`crate::assets`]).
const EXE_PIN_LINUX_CUDA13: ExePin = ExePin { backend: Backend::Cuda13, size: 165_215_792, sha256: "7b3a875b31d3c631a28d60da2fe24614ffe1bd3caf7e0ab80fd67d0dd2802005", family: None };
const KIND: &str = "tokenizer";
/// `version` in the `BUILD.json` of the pinned engine zips.
pub const ENGINE_VERSION: &str = "0.1.66";

pub struct PolyStrataAdapter {
    library: Library,
    scan_dirs: Vec<(PathBuf, String)>,
    python: Option<PathBuf>,
    control: Option<PathBuf>,
    downloader: Option<std::sync::Arc<dyn Downloader>>,
    /// Mirrors for the assets an install fetches; the shipped default until a caller with settings hands its list over.
    mirrors: crate::mirrors::EngineMirrors,
}

pub(crate) struct EngineFolder {
    pub(crate) version: String,
    pub(crate) src: Option<String>,
}

pub(crate) fn detect_engine(dir: &Path, backend: Backend) -> Option<EngineFolder> {
    let exe = [dir.join("strata-poly.exe"), dir.join("strata-poly")].into_iter().find(|p| p.is_file())?;
    let linux = exe.file_name().is_some_and(|n| n == "strata-poly");
    let pin = if linux {
        (backend == Backend::Cuda13).then_some(&EXE_PIN_LINUX_CUDA13)?
    } else {
        EXE_PINS.iter().find(|p| p.backend == backend)?
    };
    if std::fs::metadata(&exe).ok()?.len() != pin.size {
        return None;
    }
    let build: Value = serde_json::from_slice(&std::fs::read(dir.join("BUILD.json")).ok()?).ok()?;
    match pin.family {
        // A HIP package: its BUILD.json names the backend and the card family the kernels were compiled for, and the
        // zip carries its own ROCm runtime, so no NVIDIA DLL is expected next to the executable.
        Some(family) => {
            if build.get("backend")?.as_str()? != "hip" || build.get("family")?.as_str()? != family {
                return None;
            }
        }
        // The CUDA package: CUDA 13, and the three runtime libraries installed next to it (the archive ships none).
        None => {
            if !build.get("cuda")?.as_str()?.starts_with("13") {
                return None;
            }
            let libs: &[&str] = if linux { &CUDA_SOS } else { &CUDA_DLLS };
            if !libs.iter().all(|d| dir.join(d).is_file()) {
                return None;
            }
        }
    }
    let (sha, _) = sha256_file(&exe).ok()?;
    if sha != pin.sha256 {
        return None;
    }
    Some(EngineFolder { version: build.get("version")?.as_str()?.to_string(), src: build.get("src").and_then(Value::as_str).map(str::to_string) })
}

/// The variant of an engine folder found on this PC, from the executable's own pin: folders are scanned without knowing
/// which package they are, and the size and SHA-256 of `strata-poly` say which one.
pub(crate) fn detect_engine_any(dir: &Path) -> Option<(EngineFolder, Backend)> {
    if dir.join("strata-poly").is_file() {
        return detect_engine(dir, Backend::Cuda13).map(|e| (e, Backend::Cuda13));
    }
    EXE_PINS.iter().find_map(|p| detect_engine(dir, p.backend).map(|e| (e, p.backend)))
}

/// A PolyStrata control folder: `serve/server.py` that names `strata-poly`, plus the tools.
pub(crate) fn is_poly_control(p: &Path) -> bool {
    p.join("tools").join("strata_tokenizer.py").is_file() && std::fs::read_to_string(p.join("serve").join("server.py")).is_ok_and(|s| s.contains("strata-poly"))
}

fn find_control(engine_dir: &Path, explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return is_poly_control(p).then(|| p.to_path_buf());
    }
    let src = engine_dir.parent()?.join("source");
    std::fs::read_dir(src).ok()?.flatten().map(|e| e.path().join("terminal")).find(|p| is_poly_control(p))
}

impl PolyStrataAdapter {
    pub fn new(library: Library) -> Self {
        Self { library, scan_dirs: vec![], python: None, control: None, downloader: None, mirrors: crate::mirrors::EngineMirrors::defaults() }
    }

    /// Downloader used by [`install`](EngineAdapter::install); default is the `plinth-runtime` one.
    pub fn with_downloader(mut self, d: std::sync::Arc<dyn Downloader>) -> Self {
        self.downloader = Some(d);
        self
    }

    /// The GitHub mirrors of the person's settings (`Settings::github_mirrors`), in the order they are tried; the
    /// official address is always tried last. An empty list means the official address only, and `PLINTH_NO_MIRROR`
    /// turns every mirror off.
    pub fn with_mirrors(mut self, mirrors: crate::mirrors::EngineMirrors) -> Self {
        self.mirrors = mirrors.honouring_no_mirror();
        self
    }

    pub fn with_scan_dir(mut self, dir: impl Into<PathBuf>, origin: impl Into<String>) -> Self {
        self.scan_dirs.push((dir.into(), origin.into()));
        self
    }

    pub fn with_python(mut self, p: impl Into<PathBuf>) -> Self {
        self.python = Some(p.into());
        self
    }

    pub fn with_control_dir(mut self, p: impl Into<PathBuf>) -> Self {
        self.control = Some(p.into());
        self
    }

    pub fn library(&self) -> &Library {
        &self.library
    }

    fn pick_build(&self, opts: &LaunchOptions) -> Result<InstalledBuild> {
        let installed = self.installed();
        match &opts.build {
            Some(want) => installed.into_iter().find(|b| &b.build == want),
            None => installed.into_iter().next(),
        }
        .ok_or_else(|| Error::NoBuild { engine: "PolyStrata".into() })
    }

    /// The identity the tokenizer folder must have to be used with this build.
    pub fn tokenizer_inputs(&self, build: &InstalledBuild) -> Result<Inputs> {
        self.tokenizer_inputs_for(build, None)
    }

    /// The part of a tokenizer identity that names the build and its control tools, without any model.
    fn tokenizer_build_sources(&self, build: &InstalledBuild) -> Result<(String, Vec<SourceInput>)> {
        let env = PyEnv::from_build(build)?;
        let mut sources = Vec::new();
        for (name, sha) in control::tool_shas(&env.control_dir, &["strata_tokenizer.py"])? {
            sources.push(SourceInput::new(format!("tool:{name}"), sha));
        }
        let (exe_sha, _) = sha256_file(&build.server_exe).map_err(|e| Error::Unsupported(format!("could not hash {}: {e}", build.server_exe.display())))?;
        sources.push(SourceInput::new("engine:strata-poly.exe", exe_sha));
        let (srv, _) = sha256_file(&env.server_py()).map_err(|e| Error::Unsupported(format!("could not hash {}: {e}", env.server_py().display())))?;
        sources.push(SourceInput::new("control:server.py", srv));
        Ok((format!("strata-poly {}", build.build.version), sources))
    }

    /// The same identity for one model: the verified file set keeps its published hashes, any other file
    /// is named by its own size and modification time so two models never share a converted tokenizer.
    pub fn tokenizer_inputs_for(&self, build: &InstalledBuild, model: Option<&ModelFiles>) -> Result<Inputs> {
        let (engine_version, build_sources) = self.tokenizer_build_sources(build)?;
        let mut sources = match model {
            Some(m) => qwen4::conversion_sources(&self.library, m),
            None => qwen4::gguf_sources(),
        };
        sources.extend(build_sources);
        Ok(Inputs {
            engine_id: "polystrata".into(),
            engine_version,
            format_version: 1,
            prep_flags: vec!["route=polystrata".into(), "artifact=tokenizer".into()],
            sources,
        })
    }

    /// Whether the library holds any complete tokenizer folder whose stamp was written for this build,
    /// for any model. The tokenizer fingerprint includes the model's content identity, so the published
    /// model's [`Self::tokenizer_status`] alone cannot see a tokenizer made for another model; an update
    /// compatibility hint has to see those too. This is a read-only hint: nothing is created, changed or
    /// removed and the result is never used as an authorization or a start condition.
    ///
    /// Only real `derived/polystrata/tokenizer-<16 lowercase hex>` folders inside this library are read.
    /// `.partial` folders, unrelated names, links/reparse points, oversized or unreadable stamps and
    /// damaged records are ignored; one bad entry never hides another valid one.
    pub fn has_prepared_tokenizer_for(&self, build: &InstalledBuild) -> bool {
        /// Stamps are a few KB; a much larger file is a damaged or unrelated record and is ignored
        /// without reading it into memory.
        const STAMP_LIMIT: u64 = 1 << 20;
        fn is_real_dir(path: &Path) -> bool {
            std::fs::symlink_metadata(path).is_ok_and(|m| !crate::reparse::metadata_is_link(path, &m) && m.file_type().is_dir())
        }
        fn is_real_file(path: &Path) -> bool {
            std::fs::symlink_metadata(path).is_ok_and(|m| !crate::reparse::metadata_is_link(path, &m) && m.file_type().is_file())
        }
        /// The allowed complete tokenizer layout inside `dir`, relative with `/` separators.
        fn complete_tokenizer_rel(dir: &Path) -> Option<&'static str> {
            let tokenizer = dir.join("tokenizer");
            if !is_real_dir(&tokenizer) {
                return None;
            }
            if is_real_dir(&tokenizer.join("tokenizer")) && is_real_file(&tokenizer.join("tokenizer").join("tokenizer.json")) {
                return Some("tokenizer/tokenizer/tokenizer.json");
            }
            is_real_file(&tokenizer.join("tokenizer.json")).then_some("tokenizer/tokenizer.json")
        }
        /// A recorded artifact must stay inside this tokenizer folder, with no link/reparse point in
        /// any component, and be a regular file. Returns its actual size.
        fn artifact_file_size(dir: &Path, rel: &str) -> Option<u64> {
            let components: Vec<_> = Path::new(rel).components().collect();
            if components.is_empty() {
                return None;
            }
            let mut current = dir.to_path_buf();
            for (index, component) in components.iter().enumerate() {
                let std::path::Component::Normal(name) = component else { return None; };
                current.push(name);
                let meta = std::fs::symlink_metadata(&current).ok()?;
                if crate::reparse::metadata_is_link(&current, &meta) {
                    return None;
                }
                if index + 1 == components.len() {
                    return meta.file_type().is_file().then_some(meta.len());
                }
                if !meta.file_type().is_dir() {
                    return None;
                }
            }
            None
        }
        fn read_stamp(path: &Path) -> Option<plinth_core::fingerprint::Stamp> {
            use std::io::Read;
            let meta = std::fs::symlink_metadata(path).ok()?;
            if crate::reparse::metadata_is_link(path, &meta) || !meta.file_type().is_file() || meta.len() > STAMP_LIMIT {
                return None;
            }
            let file = std::fs::File::open(path).ok()?;
            let mut bytes = Vec::new();
            file.take(STAMP_LIMIT + 1).read_to_end(&mut bytes).ok()?;
            if bytes.len() as u64 > STAMP_LIMIT {
                return None;
            }
            serde_json::from_slice(&bytes).ok()
        }
        fn is_tokenizer_dir_name(name: &str) -> bool {
            name.strip_prefix("tokenizer-").is_some_and(|hex| hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
        }
        let Ok((engine_version, expected)) = self.tokenizer_build_sources(build) else { return false; };
        let derived = self.library.root().join("derived");
        let dir = derived.join(EngineId::Polystrata.as_str());
        if !is_real_dir(&derived) || !is_real_dir(&dir) {
            return false;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { return false; };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue; };
            if !is_tokenizer_dir_name(name) {
                continue;
            }
            let path = entry.path();
            if !is_real_dir(&path) {
                continue;
            }
            let Some(stamp) = read_stamp(&path.join("build_stamp.json")) else { continue; };
            let Ok(normalized) = stamp.inputs.normalized() else { continue; };
            if normalized.fingerprint().ok().as_deref() != Some(stamp.fingerprint.as_str())
                || normalized.engine_id != "polystrata"
                || normalized.engine_version != engine_version
                || normalized.format_version != 1
                || normalized.prep_flags.len() != 2
                || !normalized.prep_flags.iter().any(|f| f == "route=polystrata")
                || !normalized.prep_flags.iter().any(|f| f == "artifact=tokenizer")
            {
                continue;
            }
            if !expected.iter().all(|s| normalized.sources.iter().any(|x| x.role == s.role && x.sha256 == s.sha256)) {
                continue;
            }
            if !normalized.sources.iter().any(|s| !expected.iter().any(|b| b.role == s.role)) {
                continue;
            }
            let Some(tokenizer_rel) = complete_tokenizer_rel(&path) else { continue; };
            if stamp.artifacts.is_empty() {
                continue;
            }
            let mut records_tokenizer = false;
            let mut complete = true;
            for artifact in &stamp.artifacts {
                let Some(size) = artifact_file_size(&path, &artifact.path) else { complete = false; break; };
                if size != artifact.size {
                    complete = false;
                    break;
                }
                if artifact.path.replace(char::from(92), "/") == tokenizer_rel {
                    records_tokenizer = true;
                }
            }
            if complete && records_tokenizer {
                return true;
            }
        }
        false
    }

    /// The conversion that extracts the tokenizer from shard 1 with the PolyStrata fork's own
    /// `strata_tokenizer.py`. About 14 MB; takes seconds.
    pub fn tokenizer_job(&self, build: &InstalledBuild, model: &ModelFiles) -> Result<Job> {
        let env = PyEnv::from_build(build)?;
        let tool = env.tools_dir().join("strata_tokenizer.py").to_string_lossy().into_owned();
        let tok_est = crate::write_estimate::polystrata_tokenizer_bytes(&self.library, model);
        Ok(Job {
            engine: EngineId::Polystrata,
            kind: KIND,
            inputs: self.tokenizer_inputs_for(build, Some(model))?,
            steps: vec![Step {
                name: "tokenizer",
                label: "Extract the tokenizer from the first GGUF file (strata_tokenizer.py)".into(),
                program: env.python.clone(),
                args: vec!["-u".into(), tool, "--gguf".into(), model.shards[0].to_string_lossy().into_owned(), "--out".into(), "{work}/tokenizer".into()],
                env: vec![],
                est_bytes: tok_est.bytes,
                outputs: vec!["tokenizer"],
                accept: Accept::ExitZero,
                script: None,
                native: None,
            }],
            required: vec!["tokenizer/tokenizer/tokenizer.json"],
            sources: qwen4::conversion_files(&self.library, model),
            write_exact: tok_est.exact,
            verify: None,
        })
    }

    pub fn tokenizer_status(&self, build: &InstalledBuild) -> Result<(PathBuf, Status)> {
        derived::lookup(&self.library, EngineId::Polystrata, KIND, &self.tokenizer_inputs(build)?)
    }

    /// The same for one model (see [`Self::tokenizer_inputs_for`]).
    pub fn tokenizer_status_for(&self, build: &InstalledBuild, model: &ModelFiles) -> Result<(PathBuf, Status)> {
        derived::lookup(&self.library, EngineId::Polystrata, KIND, &self.tokenizer_inputs_for(build, Some(model))?)
    }

    /// Adopts the tokenizer folder from an earlier build's `ready.json`. Same rules as
    /// [`crate::strata::StrataAdapter::adopt_gguf`]: confirm, link, stamp; nothing is rebuilt.
    pub fn adopt_tokenizer(&self, ready_json: &Path, verify_output_hash: bool, sink: &dyn Progress) -> Result<AdoptReport> {
        let build = self.pick_build(&LaunchOptions::default())?;
        let ready = Ready::load(ready_json)?;
        let expected = self.tokenizer_inputs(&build)?;
        if ready.str_at("/identity/route") != Some("polystrata") {
            return Err(Error::Unsupported(format!("{} is not a PolyStrata record.", ready_json.display())));
        }
        let recorded_sources = ready.get("/identity/sources").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut sources = Vec::new();
        for (i, rec) in recorded_sources.iter().enumerate() {
            sources.push(SourceInput::new(format!("weights:shard-{}", i + 1), rec.get("sha256").and_then(Value::as_str).unwrap_or("")));
        }
        if let Some(t) = ready.get("/identity/tools").and_then(Value::as_object) {
            for (k, v) in t {
                sources.push(SourceInput::new(format!("tool:{k}"), v.as_str().unwrap_or("")));
            }
        }
        sources.push(SourceInput::new("engine:strata-poly.exe", ready.str_at("/identity/engine/sha256").unwrap_or("")));
        sources.push(SourceInput::new("control:server.py", ready.str_at("/identity/control/sha256").unwrap_or("")));
        let version = ready.str_at("/identity/engine/build/version").unwrap_or("");
        let recorded = Inputs {
            engine_id: "polystrata".into(),
            engine_version: format!("strata-poly {version}"),
            format_version: 1,
            prep_flags: vec!["route=polystrata".into(), "artifact=tokenizer".into()],
            sources,
        };
        derived::require_same_identity(EngineId::Polystrata, KIND, &ready, &recorded, &expected)?;
        let mut notes = Vec::new();
        for (i, pin) in GGUF_SHARDS.iter().enumerate() {
            let rec = recorded_sources.get(i).ok_or_else(|| Error::Unsupported(format!("The record names no source for shard {}; identity not confirmed.", i + 1)))?;
            let path = PathBuf::from(rec.get("path").and_then(Value::as_str).unwrap_or(""));
            let c = derived::confirm_source(&format!("weights:shard-{}", i + 1), &path, pin.size, qwen4::accepted_hashes(i), rec.get("sha256").and_then(Value::as_str), &ready, sink)?;
            // a digest Plinth computed here is remembered for this version of the file; one only read from a record is not
            if let Some(at) = c.hashed_at {
                model_digest::record_at(&self.library, &path, &c.sha256, model_digest::Origin::Import, at)?;
            }
            notes.push(format!("{}: {}", c.role, c.how));
        }
        let mut outs = Vec::new();
        for o in ready.get("/outputs").and_then(Value::as_array).cloned().unwrap_or_default() {
            let name = o.get("name").and_then(Value::as_str).unwrap_or("").replace('\\', "/");
            outs.push(OutFile {
                from: ready.dir().join(name.replace('/', "\\")),
                rel: PathBuf::from(&name),
                size: o.get("size").and_then(Value::as_u64).unwrap_or(0),
                sha256: o.get("sha256").and_then(Value::as_str).map(str::to_string),
            });
        }
        if !outs.iter().any(|o| o.rel.ends_with("tokenizer.json")) {
            return Err(Error::Unsupported("The record lists no tokenizer.json; the folder is incomplete and is not stamped.".into()));
        }
        derived::adopt(&self.library, EngineId::Polystrata, KIND, &recorded, &expected, &ready, &outs, verify_output_hash, notes, sink)
    }
}

/// The folder (one level in or two) that holds `tokenizer.json`.
fn resolve_tokenizer(dir: &Path) -> Option<PathBuf> {
    [dir.join("tokenizer").join("tokenizer"), dir.join("tokenizer")].into_iter().find(|p| p.join("tokenizer.json").is_file())
}

pub(crate) fn engine_args(shard1: &Path, ctx: u32, device_args: &[String], t: &control::EngineTuning, draft_vocab: Option<&Path>, extra: &[String]) -> Vec<String> {
    let mut a = vec!["--model".to_string(), shard1.to_string_lossy().into_owned()];
    if control::extra_context(extra).is_none() {
        a.extend(["--max-context".into(), ctx.to_string()]);
    }
    // the graphics cards, only when this build's own help documents the flag (see `crate::multigpu`): an engine without it picks
    // the cards itself, and Plinth does not name a card a build might refuse
    a.extend(device_args.iter().cloned());
    // The person's own `--threads` or `--vram-reserve-mib` in the extra arguments is on the command line last and is the one
    // the engine reads: Plinth writes no second copy, and the context/estimate use that value (see `EngineTuning`).
    if control::extra_flag_word(extra, "--threads").is_none() {
        a.extend(["--threads".to_string(), t.threads.to_string()]);
    }
    if !t.vram_reserve_from_extra && control::extra_flag_word(extra, "--vram-reserve-mib").is_none() {
        a.extend(["--vram-reserve-mib".to_string(), t.vram_reserve_mib.unwrap_or(control::DEFAULT_VRAM_RESERVE_MIB).to_string()]);
    }
    // `--kv` and `--conversation-cache-mib` only when Plinth's value is the one that runs: a person's own copy in their extra
    // arguments is passed once, theirs, and Plinth writes none (the conversation cache is otherwise left to the engine's own
    // default, which is the cache off on the builds read for issue #288)
    if let Some(kv) = t.kv {
        a.extend(["--kv".to_string(), kv.to_string()]);
    }
    if let Some(cache) = t.conversation_cache {
        a.extend(["--conversation-cache-mib".to_string(), cache.word()]);
    }
    // the MTP draft head's token subset and 4-bit head (issue #135), only when the control folder ships the vocabulary: the flags
    // are Plinth's own, so they come before the person's arguments
    if let Some(vocab) = draft_vocab {
        a.extend(["--draft-vocab-file".to_string(), vocab.to_string_lossy().into_owned(), "--draft-head-q4".to_string()]);
    }
    // the person's own extra arguments, last and verbatim (validated in the plan)
    a.extend(extra.iter().cloned());
    a
}

/// The graphics cards of one PolyStrata start, and the argument that spreads the model over them (see [`crate::gpuplan`]).
///
/// The real `strata-poly.exe` `0.1.66` documents no device flag at all: its `--layer-split S` spreads "across the CUDA devices this
/// process sees, in their order", and its default is "the first card alone". So:
///
/// * every card that suits the build, whether it was asked for as `auto` (the default) or named exactly (`--devices 0,1` on a
///   two-card PC), is the same request: the help documents `--layer-split auto`, every card of the set runs, and the figure is their
///   total. A real `auto` launch split layers 0–21 / 22–39 over the two cards; naming the same two cards used to get **no**
///   `--layer-split` at all and a 1536-token context while `auto` got 297984 — a request that covers every suitable card must get the
///   same launch;
/// * a strict subset (two of three cards) is bound with `CUDA_VISIBLE_DEVICES` (or `HIP_VISIBLE_DEVICES` on a HIP build), in the probe's order: the engine sees only the chosen
///   cards, so its own `--layer-split auto` spreads over exactly them, and its figures are theirs — never one card while two are
///   estimated, and never a spread over the card that was left out;
/// * one chosen card, a build whose help documents no split, or one that could not be asked: the engine's own default is the first
///   device it sees, so Plinth binds that single card with the platform's visibility variable and the launch really uses the card whose free
///   video memory was read, with a note that says which;
/// * a person's own extra arguments that name the spread: theirs win, and Plinth's `--layer-split auto` steps back.
///
/// Nothing is refused. `ask` is `false` for a preview, which runs no program and reads what a start already wrote down.
fn device_plan(build: &InstalledBuild, options: &LaunchOptions, hw: &HardwareFacts, ask: bool) -> crate::gpuplan::GpuPlan {
    let help = if ask {
        crate::multigpu::read_help_in(&build.root, &build.server_exe)
    } else {
        crate::multigpu::known_help_in(&build.root, &build.server_exe)
    };
    plan_with_answer(build, options, hw, ask, help.as_ref())
}

// A published workbench run replays the start decision without executing the build again.
// An unanswered probe still needs the single-card visibility binding, unlike a preview.
fn plan_with_answer(build: &InstalledBuild, options: &LaunchOptions, hw: &HardwareFacts, ask: bool, answered: Option<&crate::multigpu::HelpFlags>) -> crate::gpuplan::GpuPlan {
    use crate::gpuplan::{GpuPlan, Supported};
    use crate::hardware::{Devices, GpuSet};
    use crate::multigpu::{self, Help, Policy, Route, ValueForm};
    let requested = options.tuning.devices.clone().unwrap_or(Devices::Auto);
    let (cards, cpu_ignored) = hw.launch_gpus(&requested, build.build.backend.gpu_vendor(), options.force_cpu, true);
    let help_arg = if ask { Help::Asked(answered) } else { answered.map_or(Help::NotRun, |h| Help::Asked(Some(h))) };
    let policy = multigpu::policy(Route::PolyStrata, help_arg);
    let form = answered.and_then(|h| h.device);
    let supported = Supported::of(&policy, form);
    let best = hw.best_card(&cards, build.build.backend.gpu_vendor(), build.build.backend.gpu_vendor());
    let one = best.map_or(GpuSet::default(), |c| GpuSet { indices: vec![c] });
    let one_number = hw.vendor_indices(&one).first().copied().unwrap_or(0).to_string();
    let user = multigpu::user_device_args(&options.extra_args);
    if cards.is_empty() {
        return GpuPlan::cpu(requested, supported).with_user_args(hw, &user);
    }
    // Every card that suits this build: what `auto` asked for (and what a CPU choice becomes on a card-only engine), and also what
    // naming exactly that set asks for. A blind spread can honour both; a strict subset needs the visibility binding below.
    let suitable = hw.select_gpus(&Devices::Auto, build.build.backend.gpu_vendor());
    let covers_all = cards.indices == suitable.indices;
    let asked_every = matches!(requested, Devices::Auto) || cpu_ignored;
    let every = asked_every || covers_all;
    // CUDA numbers its own devices, so the binding uses the vendor indices of the chosen cards (the same numbers `--devices` means
    // to the person), never the probe's indices when another vendor's card sits between them.
    let visibility = |set: &GpuSet| {
        if set.is_empty() {
            Vec::new()
        } else if build.build.backend.is_hip() {
            // AMD: the HIP runtime reads HIP_VISIBLE_DEVICES, and the control server chooses its reader and GPU
            // telemetry from the same word. CUDA_VISIBLE_DEVICES would not bind a HIP engine.
            vec![("HIP_VISIBLE_DEVICES".to_string(), hw.vendor_indices(set).iter().map(usize::to_string).collect::<Vec<_>>().join(","))]
        } else {
            GpuPlan::cuda_visibility(&hw.vendor_indices(set))
        }
    };
    let spread = |enable: &[&str]| enable.iter().map(|s| (*s).to_string()).collect::<Vec<String>>();
    // A HIP start must name its cards even when that set is every suitable card: the control server's `hip_auto_devices`
    // otherwise asks the engine's own `strata-device` probe and may narrow the launch to one card, while Plinth's plan says it
    // spreads over all of them. CUDA has no such auto narrowing, so a CUDA all-card start stays argument-only.
    let all_env = |set: &GpuSet| if build.build.backend.is_hip() { visibility(set) } else { Vec::new() };
    let visible_name = if build.build.backend.is_hip() { "HIP_VISIBLE_DEVICES" } else { "CUDA_VISIBLE_DEVICES" };
    let mut plan = match &policy {
        // every suitable card, asked for as `auto` or named exactly: the engine's own documented spread over them all
        Policy::SpreadsAll { enable } if cards.is_multi() && every => GpuPlan::cards(requested.clone(), supported.clone(), cards.clone(), spread(enable))
            .with_env(all_env(&cards))
            .with_note(if asked_every {
                format!(
                    "The model is spread over {} cards ({}), because this build's `--help` documents `{}` and that spreads across every device it sees.",
                    cards.len(),
                    cards.names(hw).join(" + "),
                    enable.join(" ")
                )
            } else {
                format!(
                    "You chose every card that suits this build ({}), so this is the same launch as `auto`: this build's `--help` documents `{}`, which spreads the model across every device it sees, and all of them are here.",
                    cards.names(hw).join(" + "),
                    enable.join(" ")
                )
            }),
        // a strict subset of the cards that suit the build: bind the engine to exactly the chosen cards, then let it spread over them
        Policy::SpreadsAll { enable } if cards.is_multi() => GpuPlan::cards(requested.clone(), supported.clone(), cards.clone(), spread(enable))
            .with_env(visibility(&cards))
            .with_note(format!(
                "PolyStrata takes no device list: its `--layer-split auto` spreads across every device the process sees. You chose {} of the {} cards that suit this build ({}), so Plinth passes `{}` and sets {} to those cards in that order: the engine sees only them and spreads the model over them, and every other card stays invisible to it. Nothing is refused.",
                cards.len(),
                suitable.len(),
                cards.names(hw).join(" + "),
                enable.join(" "),
                visible_name
            )),
        // one chosen card on a build that spreads blindly: bind it, so the card whose figures were read is the card that runs
        Policy::SpreadsAll { .. } if !asked_every => GpuPlan::one_of(requested.clone(), supported.clone(), best.unwrap_or(0), vec![])
            .with_env(visibility(&one))
            .with_note(format!(
                "PolyStrata takes no device list, and with one card chosen there is nothing to spread: Plinth sets {} to {} so the engine runs on that card (its own default is the first device it sees), and the context and estimate are that card's. Nothing is refused.",
                visible_name,
                one.names(hw).join(" + ")
            )),
        // `auto` (or a CPU choice) on a PC with one suitable card: one card is the whole set
        Policy::SpreadsAll { .. } => GpuPlan::one_of(requested.clone(), supported.clone(), best.unwrap_or(0), vec![]).with_env(visibility(&one)),
        Policy::DeviceList { flag, enable } => GpuPlan::cards(
            requested.clone(),
            supported.clone(),
            cards.clone(),
            crate::multigpu::DeviceArgs::list(
                flag,
                enable,
                &hw.vendor_indices(&cards).iter().map(usize::to_string).collect::<Vec<_>>(),
                form.unwrap_or(ValueForm::Comma),
            )
            .args,
        ),
        Policy::RepeatedDevice { flag } => GpuPlan::cards(
            requested.clone(),
            supported.clone(),
            cards.clone(),
            crate::multigpu::DeviceArgs::list(flag, &[], &hw.vendor_indices(&cards).iter().map(usize::to_string).collect::<Vec<_>>(), ValueForm::Repeated).args,
        ),
        // one card, named by the flag: a list that selects a card without spreading the model is the same launch here
        Policy::OneDevice { flag } | Policy::ListSelectsOne { flag } => {
            GpuPlan::one_of(requested.clone(), supported.clone(), best.unwrap_or(0), crate::multigpu::DeviceArgs::one(flag, &one_number).args)
        }
        // a tensor split over the cards named: a strict subset is bound like the blind spread above
        Policy::TensorSplit if every => GpuPlan::cards(requested.clone(), supported.clone(), cards.clone(), vec!["--layer-split".to_string(), "auto".to_string()]),
        Policy::TensorSplit => GpuPlan::cards(requested.clone(), supported.clone(), cards.clone(), vec!["--layer-split".to_string(), "auto".to_string()])
            .with_env(visibility(&cards))
            .with_note(format!(
                "This build spreads the model by weight over the cards it sees. You chose {} of the {} cards that suit it, so Plinth sets CUDA_VISIBLE_DEVICES to those cards and the spread stays on them.",
                cards.len(),
                suitable.len()
            )),
        Policy::Unclear { why } => GpuPlan::one_of(requested.clone(), supported.clone(), best.unwrap_or(0), vec![])
            .with_env(visibility(&one))
            .with_note(format!(
                "This build's `--help` names more than one card but not how they are given ({why}), so this launch uses one card ({}) and CUDA_VISIBLE_DEVICES makes sure that is the one the engine sees; the others stay idle. Nothing is refused.",
                one.names(hw).join(" + ")
            )),
        Policy::ChoosesItself => GpuPlan::one_of(requested.clone(), supported.clone(), best.unwrap_or(0), vec![])
            .with_env(visibility(&one))
            .with_note(format!(
                "PolyStrata documents no device flag that names the cards, so it would run on the first device it sees; Plinth sets {} to {} so the card it read is the card that runs, and the context and estimate are that card's. Nothing is refused. Add `--layer-split auto` to the extra arguments to spread over more than one card.",
                visible_name,
                one.names(hw).join(" + ")
            )),
        Policy::Unknown if ask => GpuPlan::one_of(requested.clone(), supported.clone(), best.unwrap_or(0), vec![])
            .with_env(visibility(&one))
            .with_note(format!(
                "Plinth could not ask this build for its `--help`, so it adds no split flag: the launch runs on one card ({}) and the visibility binding makes sure that is the card whose figures were read, while the others stay idle. Nothing is refused; add `--layer-split auto` to the extra arguments if this build takes it.",
                one.names(hw).join(" + ")
            )),
        Policy::Unknown => GpuPlan::one_of(requested.clone(), supported.clone(), best.unwrap_or(0), vec![])
            .with_note(format!(
                "A real start reads the build's own `--help` and passes `--layer-split auto` when it documents it, which spreads over every card it sees; this preview runs nothing and shows the one-card launch it can decide without asking ({}).",
                one.names(hw).join(" + ")
            )),
    };
    plan = plan.explain_single(hw, &cards);
    if cpu_ignored {
        plan = plan.with_note("PolyStrata runs on a graphics card only, so a CPU-only choice is not applied: this launch uses every card that suits this build.");
    }
    plan.with_user_args(hw, &user)
}

/// The plan's sentence for a speculative-decoding choice; `None` for [`Drafting::Off`], which adds no step at all (the start of a
/// person who turned drafting off). `vocab` says whether PolyStrata's draft vocabulary file was found in its control folder;
/// `mtp_layer` is the model file's own next-token block ([`mtp_layer`]), which is what the engine drafts with under `auto`.
fn drafting_step(drafting: Drafting, vocab: bool, mtp_layer: Option<u64>) -> Option<String> {
    match drafting {
        Drafting::Off => None,
        // auto is Plinth's default and the engine's own: the plan says what it means for this file, not what Plinth decided
        Drafting::Auto => Some(match mtp_layer {
            Some(layer) => format!(
                "Speculative decoding: automatic, Plinth's default. This model file carries its own MTP layer (blk.{layer}), so PolyStrata drafts with it; Plinth adds no argument for it and downloads nothing."
            ),
            None => "Speculative decoding: automatic, Plinth's default. This model file carries no MTP layer, so PolyStrata runs its normal path: no draft layer is loaded, the start is not blocked, and nothing is forced off.".into(),
        }),
        Drafting::Mtp if vocab => Some("Speculative decoding: the model's own MTP layer, with the draft vocabulary PolyStrata ships and its 4-bit draft head (about 117 MiB of video memory).".into()),
        Drafting::Mtp => Some("Speculative decoding: the model's own MTP layer; PolyStrata's draft vocabulary file is not in its control folder, so the engine keeps its full-vocabulary draft head.".into()),
    }
}

/// The block of the model file that holds the model's own MTP (next-token) layer, when the file has one: the header says how many
/// blocks at the end of `block_count` predict the next token (`<arch>.nextn_predict_layers`; Qwen4: one, `blk.40`), and those are
/// the weights PolyStrata drafts with under `auto`. `None` when the file carries none (a GGUF converted with llama.cpp's
/// `--no-mtp`, or a family without the layer): the engine then runs its normal path. This is the question `plinth models mtp-check`
/// answers for the pinned tiers, read here from the file's own header so that any model file gets an answer.
fn mtp_layer(facts: &crate::gguf::GgufFacts) -> Option<u64> {
    let nextn = facts.nextn_predict_layers.filter(|n| *n > 0)?;
    facts.block_count?.checked_sub(nextn)
}

/// A plan warning when `mtp` was chosen but the control folder has no `data/draft_vocab.bin`: the engine still runs the MTP, only without
/// the vocabulary and the 4-bit head Plinth would have passed. Nothing is downloaded (issue #135).
fn drafting_vocab_warning(drafting: Drafting, vocab: bool) -> Option<String> {
    (drafting == Drafting::Mtp && !vocab).then(|| "PolyStrata's control folder has no data/draft_vocab.bin, so this start adds no --draft-vocab-file or --draft-head-q4: the MTP drafts from the engine's full vocabulary, which uses a little more video memory. Plinth does not download the file; a newer PolyStrata control package brings it.".into())
}

/// A plan warning when the model's MTP weights are the old ones, or Plinth cannot tell which they are. Never a refusal: the engine
/// decides whether drafting starts, and the person can upgrade the weights first (`plinth models mtp-upgrade`).
fn mtp_weight_warning(lib: &Library, shard1: &Path) -> Option<String> {
    mtp_state_warning(crate::mtp::check(lib, shard1).ok()?.state)
}

/// [`mtp_weight_warning`] for one state, separated so the wording of every state is testable without a pinned 13-40 GB shard.
fn mtp_state_warning(state: crate::mtp::State) -> Option<String> {
    match state {
        crate::mtp::State::Old => Some("This model file holds the old MTP weights (official update of 2026-12-07). Drafting still starts (Plinth asks the engine for it); `plinth models mtp-upgrade` replaces them through the small pinned patch, and is worth doing before comparing speeds.".into()),
        crate::mtp::State::Unknown => Some("Plinth has no SHA-256 for this model file yet, so it cannot tell whether its MTP weights are the new ones. The start is not blocked; `plinth models mtp-check --hash` reads the file once and says.".into()),
        crate::mtp::State::UpToDate | crate::mtp::State::NotOurs => None,
    }
}

/// What this start does with the model's pictures, from the one pairing Plinth made ([`crate::vision::resolve`]): the reader in the
/// engine folder (`strata-vision.exe`, which ships beside `strata-poly.exe`) reads the projector on the CPU, and the control server
/// writes it into the run config's `"vision"` section. PolyStrata needs no family name in the config (it is a Strata fork whose
/// server does not derive a build from `model_name`), and `strata-poly.exe` itself is given no image argument at all.
pub(crate) fn vision_decision(build: &InstalledBuild, pairing: &crate::vision::Vision) -> crate::vision::VisionDecision {
    crate::vision::reader_decision(pairing, crate::vision::reader_exe(&build.bin_dir), None, false)
}

/// The picture reader's two files, when this start reads images and both are still there: the prepare refuses a start whose files are
/// gone, and this is the second look taken in `launch_spec` for a file removed in between.
fn vision_files(prepared: &Prepared) -> Option<(PathBuf, PathBuf)> {
    let projector = prepared.artifacts.get(control::VISION_PROJECTOR)?.clone();
    let reader = prepared.artifacts.get(control::VISION_READER)?.clone();
    (projector.is_file() && reader.is_file()).then_some((projector, reader))
}

impl EngineAdapter for PolyStrataAdapter {
    fn id(&self) -> EngineId {
        EngineId::Polystrata
    }

    fn probe_support(&self, hw: &HardwareFacts) -> Support {
        let (level, why, warnings) = GATE.check_advisory(hw);
        let mut reasons = vec!["The verified run used about 12 GB of video memory and 30 GB of RAM (it keeps the expert weights in RAM).".to_string()];
        reasons.extend(why);
        let mut s = qwen4::support(level, qwen4::scope_sentence("PolyStrata", WHAT), reasons);
        s.warnings.splice(0..0, warnings);
        s
    }

    fn probe_model(&self, model: &ModelFiles, hw: &HardwareFacts) -> Support {
        let base = self.probe_support(hw);
        match qwen4::require_gguf("PolyStrata", model) {
            Ok(()) => qwen4::gguf_support(&self.library, base, model, "PolyStrata", qwen4::gguf_warnings("PolyStrata", model)),
            Err(why) => Support { level: SupportLevel::Unsupported, reasons: vec![why], warnings: Vec::new() },
        }
    }

    fn discover_existing(&self) -> Vec<FoundBuild> {
        let mut out: Vec<FoundBuild> = Vec::new();
        for (root, origin) in &self.scan_dirs {
            let mut exes = engine_build::find_files(root, "strata-poly.exe", 5);
            exes.extend(engine_build::find_files(root, "strata-poly", 5));
            for exe in exes {
                let Some(dir) = exe.parent() else { continue };
                if out.iter().any(|f| f.root == dir) {
                    continue;
                }
                let Some((info, backend)) = detect_engine_any(dir) else { continue };
                let mut components = BTreeMap::new();
                if let Some(py) = control::discover_python(root, self.python.as_deref()) {
                    components.insert("python".into(), py);
                }
                if let Some(ctl) = find_control(dir, self.control.as_deref()) {
                    components.insert("control_dir".into(), ctl);
                }
                out.push(FoundBuild {
                    engine: EngineId::Polystrata,
                    version: info.version,
                    backend,
                    root: dir.to_path_buf(),
                    server_exe: exe.clone(),
                    commit: info.src,
                    origin: origin.clone(),
                    size_bytes: engine_build::tree_size(dir),
                    components,
                    recognition: None,
                    missing: Vec::new(),
                });
            }
        }
        out
    }

    /// The scan reads the builds' receipts and never runs one: the same list, nothing executed.
    fn discover_existing_readonly(&self) -> Vec<FoundBuild> {
        self.discover_existing()
    }

    fn recommend_build(&self, hw: &HardwareFacts) -> Option<BuildRef> {
        let backend = GATE.package_for_platform(hw, crate::platform::HostPlatform::host())?;
        Some(BuildRef { engine: EngineId::Polystrata, version: crate::assets::poly_engine_version(backend)?.into(), backend })
    }

    fn install(&self, version: &BuildRef, sink: &dyn Progress) -> Result<InstalledBuild> {
        let platform = crate::platform::HostPlatform::host();
        if !GATE.packages.iter().any(|(b, _)| *b == version.backend) || crate::assets::poly_package_for(version.backend, platform).is_none() {
            return Err(Error::Unsupported(format!(
                "Plinth installs PolyStrata's {} {} package only.",
                platform.word(),
                version.backend.label()
            )));
        }
        install::with_ctx_and_mirrors(&self.library, &self.downloader, &self.mirrors, sink, |ctx| install::install_polystrata(ctx, version.backend))
    }

    fn import(&self, found: &FoundBuild, sink: &dyn Progress) -> Result<InstalledBuild> {
        for (k, what) in [("python", "Python interpreter"), ("control_dir", "PolyStrata control server folder")] {
            if !found.components.contains_key(k) {
                return Err(Error::Unsupported(format!(
                    "The PolyStrata engine folder {} was found, but not its {what}. Give it with --python / --control.",
                    found.root.display()
                )));
            }
        }
        let meta = BuildMeta {
            build: BuildRef { engine: EngineId::Polystrata, version: found.version.clone(), backend: found.backend },
            commit: found.commit.clone(),
            server_exe_rel: PathBuf::from(crate::platform::exe_spelling(found.server_exe.file_name().and_then(|n| n.to_str()).unwrap_or("strata-poly"))),
            linked_components: vec![],
            external_components: ["python", "control_dir"].iter().map(|k| (k.to_string(), found.components[*k].clone())).collect(),
            library_components: vec![],
            imported_from: found.root.clone(),
        };
        engine_build::import_build(&self.library, &meta, &[LinkItem { from: found.root.clone(), to: PathBuf::from(".") }], sink)
    }

    fn installed(&self) -> Vec<InstalledBuild> {
        engine_build::installed_builds(&self.library, EngineId::Polystrata)
    }

    fn presets(&self) -> Vec<Preset> {
        control::presets()
    }

    /// Pictures reach this engine through the control server's `"vision"` section and the reader beside it (see
    /// [`vision_decision`]); the plan states what a start does with them.
    fn supports_vision(&self) -> bool {
        true
    }

    fn plan(&self, model: &ModelFiles, opts: &LaunchOptions) -> Result<PrepPlan> {
        // extra arguments are one argv list after Plinth's own; what this engine does not take stops the plan here
        check_extra_args_for(EngineId::Polystrata, false, &opts.extra_args).map_err(Error::Unsupported)?;
        // The seven new words are llama.cpp b12971's. A saved profile that asks for one here is refused with a sentence,
        // not written as a word this engine never listed.
        if let Some(c) = opts.tuning.cache_type {
            c.check_for(EngineId::Polystrata).map_err(Error::Unsupported)?;
        }
        qwen4::require_gguf("PolyStrata", model).map_err(|why| Error::Unsupported(why))?;
        let build = self.pick_build(opts)?;
        let env = PyEnv::from_build(&build)?;
        let mut steps = vec!["Read the GGUF files where they are stored; nothing is copied or moved.".to_string()];
        let mut warnings: Vec<String> = qwen4::gguf_warnings("PolyStrata", model);
        warnings.extend(qwen4::content_warnings(&self.library, "PolyStrata", model));
        // the one pairing of this plan: the sentence below and the launch are built from it, and it is pinned in the plan's options
        let pairing = crate::vision::resolve(model.first(), opts.mmproj.as_ref());
        warnings.extend(pairing.warnings.iter().cloned());
        // a tuning field PolyStrata has no option for is said, never silently dropped
        if let Some(w) = opts.tuning.ignored_warning(EngineId::Polystrata, false) {
            warnings.push(w);
        }
        let mut extra = 0;
        let mut derived_plan = None;
        let (dir, st) = self.tokenizer_status_for(&build, model)?;
        if st.usable() {
            steps.push(format!("Use the converted tokenizer in {} (stamp checked).", dir.display()));
        } else {
            let d = convert::plan(&self.library, &self.tokenizer_job(&build, model)?)?;
            steps.push("Extract the tokenizer (about 14 MB, a few seconds) with the PolyStrata tokenizer converter into the library; your model files are only read.".to_string());
            extra = d.needs_bytes;
            derived_plan = Some(d);
        }
        steps.push(format!("Start PolyStrata {} through the PolyStrata control server.", build.build.version));
        // what this start does with the model's pictures: the same reader as Strata's GGUF route, on the CPU, and the engine itself
        // is given no argument for it (its control server leaves `--vision` out for PolyStrata)
        let vision = vision_decision(&build, &pairing);
        steps.push(vision.sentence());
        // speculative decoding (issue #135): a step and the MTP weights warning, never a refusal. The vocabulary is looked up here so the
        // plan says whether this start will pass it; the launch looks again, since the folder may change in between. The model's own
        // next-token block says what `auto` does with this file (the engine's default, and Plinth's since 0.1.7).
        let drafting = opts.tuning.drafting.unwrap_or_default();
        let layer = mtp_layer(&model.facts);
        let vocab = drafting == Drafting::Mtp && control::draft_vocab_file(&env.control_dir).is_some();
        if let Some(s) = drafting_step(drafting, vocab, layer) {
            steps.push(s);
        }
        if let Some(w) = drafting_vocab_warning(drafting, vocab) {
            warnings.push(w);
        }
        if drafting != Drafting::Off {
            if let Some(w) = mtp_weight_warning(&self.library, model.first()) {
                warnings.push(w);
            }
        }
        // the plan's projector becomes an explicit choice, so the prepare and the launch use the very file this plan showed
        let mut plan_options = opts.clone();
        plan_options.mmproj = Some(match pairing.file.clone() {
            Some(file) => MmprojChoice::File(file),
            None => MmprojChoice::Off,
        });
        let input_identity = Some(qwen4::input_identity(&self.library, model));
        Ok(PrepPlan { engine: EngineId::Polystrata, model: model.clone(), options: plan_options, build, steps, extra_disk_bytes: extra, warnings, derived: derived_plan, write_cap: None, input_identity, native_pack: None })
    }

    fn resolve_inputs(&self, plan: PrepPlan, sink: &dyn Progress) -> Result<PrepPlan> {
        qwen4::resolve_plan(&self.library, plan, |m, o| self.plan(m, o), sink)
    }

    fn prepare(&self, plan: &PrepPlan, sink: &dyn Progress) -> Result<Prepared> {
        // the files must be the ones the plan was approved for, before any derived folder is looked up or reused
        qwen4::check_approved_inputs(&self.library, plan)?;
        // only a tokenizer that is not there yet is converted; everything else is looked up by `prepared_readonly`
        if matches!(self.tokenizer_status_for(&plan.build, &plan.model)?.1, Status::Missing) {
            convert::run_capped(&self.library, &self.tokenizer_job(&plan.build, &plan.model)?, sink, plan.write_cap)?;
        }
        self.prepared_readonly(plan)
    }

    fn prepared_readonly(&self, plan: &PrepPlan) -> Result<Prepared> {
        // the files must be the ones the plan was approved for, before any derived folder is looked up or read
        qwen4::check_approved_inputs(&self.library, plan)?;
        let (dir, st) = self.tokenizer_status_for(&plan.build, &plan.model)?;
        let fingerprint = match st {
            Status::Fresh { fingerprint } => fingerprint,
            Status::Missing => {
                return Err(Error::Unsupported(format!(
                    "The converted tokenizer is not in {} yet; it has to be made once (`plinth engine prepare`) before a start can use it. Nothing was converted.",
                    dir.display()
                )))
            }
            Status::Stale { changes } => {
                return Err(Error::Unsupported(format!(
                    "The PolyStrata tokenizer folder in {} no longer matches its inputs ({}); it will not be used.",
                    dir.display(),
                    changes.iter().map(|c| c.to_string()).collect::<Vec<_>>().join("; ")
                )))
            }
        };
        let tok = resolve_tokenizer(&dir).ok_or_else(|| Error::Unsupported(format!("No tokenizer.json inside {}.", dir.display())))?;
        // pictures: the plan's projector is an explicit choice; a file that cannot be used now refuses the start instead of quietly
        // running text only (see `control::check_vision_at_prepare`)
        let pairing = crate::vision::resolve(plan.model.first(), plan.options.mmproj.as_ref());
        let decision = vision_decision(&plan.build, &pairing);
        let pinned = match &plan.options.mmproj {
            Some(MmprojChoice::File(p)) => Some(p.as_path()),
            _ => None,
        };
        let mut artifacts = BTreeMap::from([("tokenizer".to_string(), tok)]);
        control::check_vision_at_prepare(pinned, crate::strata::caps_shim::vision_section_fatal(&plan.build.build), &decision, &mut artifacts)?;
        let port = free_port().map_err(|e| Error::Io { path: PathBuf::from("127.0.0.1"), source: e })?;
        Ok(Prepared {
            engine: EngineId::Polystrata,
            model: plan.model.clone(),
            options: plan.options.clone(),
            build: plan.build.clone(),
            port,
            fingerprint,
            artifacts,
        })
    }

    fn launch_spec(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts) -> LaunchSpec {
        self.spec_of(prepared, preset, hw, true)
    }

    /// A preview decides the same command line from the hardware alone, without running the engine's `--help` to read whether this
    /// build takes `--device`; `probes` says what a real start would ask.
    fn launch_spec_preview(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts) -> LaunchPreview {
        let plan = device_plan(&prepared.build, &prepared.options, hw, false);
        let mut probes = Vec::new();
        // only what a preview could not decide is worth naming: when the build's answer is known (a start or a fit wrote it down), its
        // command line and the start's are the same, including `--layer-split auto` and the visibility binding
        if matches!(plan.supported, crate::gpuplan::Supported::Unknown) {
            let requested = prepared.options.tuning.devices.clone().unwrap_or(crate::hardware::Devices::Auto);
            let cards = hw.launch_gpus(&requested, prepared.build.build.backend.gpu_vendor(), prepared.options.force_cpu, true).0;
            if cards.is_multi() {
                probes.push(format!(
                    "a real start runs `{} --help` (a fraction of a second) and passes `--layer-split auto` when that help documents it, which spreads over every CUDA device it sees; this preview runs nothing and shows the one-card launch it can decide without asking",
                    prepared.build.server_exe.display()
                ));
            }
        }
        LaunchPreview { spec: self.spec_of(prepared, preset, hw, false), plan, probes }
    }

    fn launch_notes(&self, prepared: &Prepared, hw: &HardwareFacts) -> Vec<String> {
        let mut notes = Vec::new();
        // no program is run here: a note is written on a preview too, so it uses what a start already read from the build's `--help`
        notes.extend(device_plan(&prepared.build, &prepared.options, hw, false).notes.iter().cloned());
        // The engine keeps a floor: 0.1.66 raises a smaller `--vram-reserve-mib` to 256 MiB (`engine/src/poly/engine.cpp`).
        // The launch still writes the number the person set, and the context above is sized with the floor, so the note says
        // what the engine really keeps instead of letting the estimate and the engine disagree by the difference.
        let t = control::EngineTuning::for_engine(EngineId::Polystrata, &prepared.options, hw);
        if t.vram_reserve_mib.is_some_and(|mib| mib < control::POLY_MIN_VRAM_RESERVE_MIB) {
            notes.push(format!(
                "The engine keeps {} MiB of video memory free whatever the launch asks: 0.1.66 raises a smaller `--vram-reserve-mib` ({}) to that. Plinth still passes the number you set, and this plan's context length is made with the {} MiB the engine really keeps.",
                control::POLY_MIN_VRAM_RESERVE_MIB,
                t.vram_reserve_mib.unwrap_or(0),
                control::POLY_MIN_VRAM_RESERVE_MIB
            ));
        }
        notes.extend(self.drafting_notes(prepared));
        notes
    }

    fn gpu_plan(&self, build: &InstalledBuild, _model: &ModelFiles, hw: &HardwareFacts, opts: &LaunchOptions) -> crate::gpuplan::GpuPlan {
        device_plan(build, opts, hw, true)
    }
}

impl PolyStrataAdapter {
    /// [`EngineAdapter::launch_spec`] with the graphics cards decided (`ask_help`: whether this start may run the engine's `--help`).
    fn spec_of(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts, ask_help: bool) -> LaunchSpec {
        let env = PyEnv::from_build(&prepared.build).expect("checked in plan");
        let device = device_plan(&prepared.build, &prepared.options, hw, ask_help);
        Self::control_launch(prepared, preset, hw, env, device)
    }

    fn control_launch(prepared: &Prepared, preset: &Preset, hw: &HardwareFacts, env: PyEnv, device: crate::gpuplan::GpuPlan) -> LaunchSpec {
        let t = control::EngineTuning::for_engine(EngineId::Polystrata, &prepared.options, hw);
        // Size context from the effective set, never from the requested sum.
        let ctx = control::engine_context_on(preset.id, &prepared.options, &prepared.model, hw, &t, prepared.build.build.backend.gpu_vendor(), Some(&device));
        let alias = prepared.options.alias.clone().unwrap_or_else(|| prepared.model.name.clone());
        // speculative decoding (issue #135): PolyStrata's control server turns `off` into `--no-draft` and leaves `auto` / `mtp` to the
        // engine. The draft vocabulary and the 4-bit draft head are this start's own arguments, only for `mtp` and only when the control
        // folder ships the file.
        let drafting = prepared.options.tuning.drafting.unwrap_or_default();
        let draft_vocab = (drafting == Drafting::Mtp).then(|| control::draft_vocab_file(&env.control_dir)).flatten();
        // the reader's `model` is the GGUF shard the engine reads (shard 1); PolyStrata's control server adds no `--vision` of its
        // own for this engine, so the section is the whole of it
        let section = control::VisionSection::of_prepared(prepared, prepared.model.first().to_path_buf());
        let cfg = ControlConfig {
            backend: control::control_backend(prepared.build.build.backend),
            exe: prepared.build.server_exe.clone(),
            args: engine_args(prepared.model.first(), ctx, &device.args, &t, draft_vocab.as_deref(), &prepared.options.extra_args),
            tokenizer: prepared.artifacts["tokenizer"].clone(),
            model_name: alias.clone(),
            family_model_name: None,
            components_dir: None,
            vision: section,
            // PolyStrata's control server takes its cards from the `--layer-split` arguments and the visibility binding Plinth sets
            // on the launch, never from a run config `"gpu"` list: its owner's config has neither key
            gpu: Vec::new(),
            layer_split: None,
            arch: "qwen4exp",
            lib_dirs: vec![prepared.build.bin_dir.clone()],
            log_name: "strata-poly.log",
            mtp_flag: false,
            drafting,
            thinking_off: control::thinking_off_by_default(),
        };
        let mut spec = control::control_spec(EngineId::Polystrata, &env, &cfg, prepared.port, alias);
        // the cards the plan bound (`CUDA_VISIBLE_DEVICES`/`HIP_VISIBLE_DEVICES`, and `CUDA_DEVICE_ORDER`): the engine is inherited from this process, so the set
        // the plan sized its context from is exactly the set the engine sees
        spec.env.extend(device.env.iter().cloned());
        spec
    }

    /// The drafting half of [`EngineAdapter::launch_notes`] (issue #135).
    fn drafting_notes(&self, prepared: &Prepared) -> Vec<String> {
        let mut notes = Vec::new();
        match prepared.options.tuning.drafting.unwrap_or_default() {
            Drafting::Off => {}
            // auto is the engine's own behaviour: say what it means for this file, so nobody has to guess whether Plinth asked for a
            // drafter or not (it did not: no flag is added either way)
            Drafting::Auto => notes.push(match mtp_layer(&prepared.model.facts) {
                Some(layer) => format!("Speculative decoding is automatic (Plinth's default): this model file carries its own MTP layer (blk.{layer}), so PolyStrata drafts with it; no argument is added for it and nothing is downloaded."),
                None => "Speculative decoding is automatic (Plinth's default): this model file carries no MTP layer, so PolyStrata runs its normal path without drafting; nothing is forced off and nothing is downloaded.".into(),
            }),
            Drafting::Mtp => notes.push(match PyEnv::from_build(&prepared.build).ok().and_then(|e| control::draft_vocab_file(&e.control_dir)) {
                Some(v) => format!("Speculative decoding: the model's own MTP layer, with {} and --draft-head-q4.", v.display()),
                None => "Speculative decoding: the model's own MTP layer (PolyStrata's control folder has no data/draft_vocab.bin, so the draft vocabulary and the 4-bit draft head are not added).".into(),
            }),
        }
        if !prepared.artifacts.contains_key(control::VISION_PROJECTOR) {
            return notes;
        }
        match vision_files(prepared) {
            Some((projector, reader)) => notes.push(format!(
                "Images are on: {} reads the vision projector {} on the CPU, so it takes no video memory; the first picture of a conversation takes a moment longer than a text-only turn.",
                reader.file_name().and_then(|n| n.to_str()).unwrap_or("the picture reader"),
                projector.display()
            )),
            None => notes.push("Images are off for this start: the vision projector or the picture reader was removed between the plan and the launch. Load it again to run with pictures.".into()),
        }
        notes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_build(dir: &Path) -> InstalledBuild {
        sample_build_with(dir, Backend::Cuda13)
    }

    fn sample_build_with(dir: &Path, backend: Backend) -> InstalledBuild {
        let exe = dir.join("strata-poly.exe");
        std::fs::write(&exe, b"poly").unwrap();
        InstalledBuild {
            build: BuildRef { engine: EngineId::Polystrata, version: "0.1.66".into(), backend },
            root: dir.to_path_buf(),
            bin_dir: dir.to_path_buf(),
            server_exe: exe,
            mode: InstallMode::Hardlinked,
            commit: None,
            components: Default::default(),
        }
    }

    fn poly_amd_pc() -> HardwareFacts {
        use crate::hardware::{GpuFacts, GpuVendor};
        let card = |name: &str, mib: u64, free: u64, cc| GpuFacts { name: name.into(), vendor: GpuVendor::Amd, vram_total_mib: mib, vram_free_mib: Some(free), compute_capability: Some(cc), driver_version: None, uuid: None };
        HardwareFacts { gpus: vec![card("RX 7900 XT", 20480, 19000, (11, 0)), card("RX 9070", 16303, 15000, (12, 0))], ram_total_bytes: 64 << 30, ram_free_bytes: Some(48 << 30) }
    }

    fn poly_pc() -> HardwareFacts {
        use crate::hardware::{GpuFacts, GpuVendor};
        let card = |name: &str, mib: u64, free: u64, cc| GpuFacts { name: name.into(), vendor: GpuVendor::Nvidia, vram_total_mib: mib, vram_free_mib: Some(free), compute_capability: Some(cc), driver_version: None, uuid: None };
        HardwareFacts { gpus: vec![card("RTX 4060", 8192, 7000, (8, 9)), card("RTX 5080", 16303, 15000, (12, 0))], ram_total_bytes: 64 << 30, ram_free_bytes: Some(48 << 30) }
    }

    /// The dual-GPU acceptance evidence, as a test: PolyStrata's `--help` documents `--layer-split auto`, which spreads across every
    /// CUDA device the process sees. Naming exactly the cards that suit the build must therefore be the same launch as `auto` (the
    /// real `auto` run split layers 0–21 / 22–39); a strict subset of three or more is bound with `CUDA_VISIBLE_DEVICES`, so two cards
    /// are never estimated while one runs; one card is bound the same way.
    #[test]
    fn explicit_devices_span_the_same_split_as_auto_and_a_subset_is_bound_to_its_cards() {
        use crate::hardware::{Devices, GpuFacts, GpuVendor};
        let t = tempfile::tempdir().unwrap();
        let b = sample_build(t.path());
        let hw = poly_pc();
        crate::multigpu::remember_help(
            &b.server_exe,
            crate::multigpu::parse_help("  --layer-split S        the model's layers across the CUDA devices this process sees, in their
                         order: S is auto (by each card's free VRAM) or the first layer of each
                         later card, as 20 or 20,30 (default: the first card alone)
"),
        );
        // the default: every suitable card, spread by the engine's own documented flag, and no visibility binding needed
        let auto = device_plan(&b, &LaunchOptions::default(), &hw, false);
        assert_eq!(auto.args, ["--layer-split", "auto"], "{auto:?}");
        assert_eq!(auto.effective.indices, [0, 1]);
        assert!(auto.env.is_empty(), "an all-card spread needs no binding: {auto:?}");
        assert_eq!(auto.memory(&hw), crate::gpuplan::GpuMemory::Known { total_mib: 8192 + 16303, free_mib: Some(7000 + 15000) });
        // naming exactly those two cards is not a subset: the same launch, arguments, binding and figures as `auto`
        let both = LaunchOptions { tuning: Tuning { devices: Some(Devices::Cards(vec![0, 1])), ..Default::default() }, ..Default::default() };
        let explicit = device_plan(&b, &both, &hw, false);
        assert_eq!(explicit.args, auto.args, "{explicit:?}");
        assert_eq!(explicit.env, auto.env, "{explicit:?}");
        assert_eq!(explicit.effective, auto.effective, "{explicit:?}");
        assert_eq!(explicit.memory(&hw), auto.memory(&hw));
        assert!(explicit.notes.iter().any(|n| n.contains("same launch as `auto`")), "{:?}", explicit.notes);
        // a start and a preview of the same build read the same written-down `--help`: the preview shows the start's arguments
        let launch = device_plan(&b, &both, &hw, true);
        assert_eq!(launch.args, explicit.args, "{launch:?}");
        assert_eq!(launch.env, explicit.env, "{launch:?}");
        // a strict subset of three cards: the engine is bound to the chosen pair, and the third card is not in the set
        let card = |name: &str, mib: u64, free: u64| GpuFacts { name: name.into(), vendor: GpuVendor::Nvidia, vram_total_mib: mib, vram_free_mib: Some(free), compute_capability: Some((8, 9)), driver_version: None, uuid: None };
        let three = HardwareFacts {
            gpus: vec![card("card A", 8192, 7000), card("card B", 12288, 11000), card("card C", 16303, 15000)],
            ram_total_bytes: 64 << 30,
            ram_free_bytes: Some(48 << 30),
        };
        let pair = LaunchOptions { tuning: Tuning { devices: Some(Devices::Cards(vec![0, 2])), ..Default::default() }, ..Default::default() };
        let plan = device_plan(&b, &pair, &three, false);
        assert_eq!(plan.args, ["--layer-split", "auto"], "{plan:?}");
        assert_eq!(plan.effective.indices, [0, 2], "{plan:?}");
        assert_eq!(plan.env, [("CUDA_DEVICE_ORDER".to_string(), "PCI_BUS_ID".to_string()), ("CUDA_VISIBLE_DEVICES".to_string(), "0,2".to_string())], "{plan:?}");
        assert!(!plan.env.iter().any(|(_, v)| v == "1" || v.contains(",1")), "the third card is invisible: {plan:?}");
        assert_eq!(plan.memory(&three), crate::gpuplan::GpuMemory::Known { total_mib: 8192 + 16303, free_mib: Some(7000 + 15000) });
        let launch = device_plan(&b, &pair, &three, true);
        assert_eq!(launch.args, plan.args, "the preview shows the start's arguments: {launch:?}");
        assert_eq!(launch.env, plan.env, "the preview shows the start's visibility binding: {launch:?}");
        // one chosen card: no spread, and the binding makes the card whose figure was read the card that runs
        let single = LaunchOptions { tuning: Tuning { devices: Some(Devices::Cards(vec![0])), ..Default::default() }, ..Default::default() };
        let plan = device_plan(&b, &single, &hw, false);
        assert!(plan.args.is_empty(), "no blind spread for a chosen card: {plan:?}");
        assert_eq!(plan.effective.indices, [0]);
        assert_eq!(plan.env, [("CUDA_DEVICE_ORDER".to_string(), "PCI_BUS_ID".to_string()), ("CUDA_VISIBLE_DEVICES".to_string(), "0".to_string())], "{plan:?}");
        assert_eq!(plan.memory(&hw).free_bytes(), Some(7000 << 20));
        assert!(plan.notes.iter().any(|n| n.contains("takes no device list")), "{:?}", plan.notes);
        // a preview that has no answer yet shows the one-card form and says a real start would ask (nothing is decided)
        let t2 = tempfile::tempdir().unwrap();
        let preview = sample_build(t2.path());
        let plan = device_plan(&preview, &LaunchOptions::default(), &hw, false);
        assert_eq!(plan.effective.indices, [1], "the best card: {plan:?}");
        assert!(plan.env.is_empty(), "nothing is bound before the build answered: {plan:?}");
        assert!(plan.notes.iter().any(|n| n.contains("A real start reads the build's own `--help`")), "{:?}", plan.notes);
        // a build that answered `--help` and documents no split either: the engine's default card is bound, so the figure is that card's
        let t3 = tempfile::tempdir().unwrap();
        let no_split = sample_build(t3.path());
        crate::multigpu::remember_help(&no_split.server_exe, crate::multigpu::parse_help("  --max-context N   tokens the attention caches hold (default: 8192)
"));
        let plan = device_plan(&no_split, &LaunchOptions::default(), &hw, false);
        assert_eq!(plan.effective.indices, [1], "{plan:?}");
        assert!(plan.args.is_empty(), "{plan:?}");
        assert_eq!(plan.env, [("CUDA_DEVICE_ORDER".to_string(), "PCI_BUS_ID".to_string()), ("CUDA_VISIBLE_DEVICES".to_string(), "1".to_string())], "{plan:?}");
        assert!(plan.unknown.is_none());
        assert_eq!(plan.memory(&hw), crate::gpuplan::GpuMemory::Known { total_mib: 16303, free_mib: Some(15000) });
    }

    #[test]
    fn a_hip_build_binds_hip_visible_devices_and_a_cuda_build_binds_cuda_visible_devices() {
        // The pinned HIP packages are AMD builds: `strata-poly.exe` reads HIP_VISIBLE_DEVICES, not the CUDA variable. The
        // same one-card choice must bind through the AMD runtime, and the run config must say "hip" (tested in control).
        let t = tempfile::tempdir().unwrap();
        let b = sample_build_with(t.path(), Backend::HipRdna3);
        let hw = poly_amd_pc();
        crate::multigpu::remember_help(
            &b.server_exe,
            crate::multigpu::parse_help("  --layer-split S        the model's layers across the CUDA devices this process sees, in their
                         order: S is auto (by each card's free VRAM) or the first layer of each
                         later card, as 20 or 20,30 (default: the first card alone)
"),
        );
        // every suitable card: no binding, the engine spreads over the cards it sees
        let all = device_plan(&b, &LaunchOptions::default(), &hw, false);
        assert_eq!(all.args, ["--layer-split", "auto"], "{all:?}");
        assert_eq!(all.env, [("HIP_VISIBLE_DEVICES".to_string(), "0,1".to_string())], "an all-card HIP start names its cards so the control's auto probe cannot narrow it: {all:?}");
        assert_eq!(all.effective.indices, [0, 1]);
        // one chosen card: HIP's own visibility variable, and no CUDA variable at all
        let one = LaunchOptions { tuning: Tuning { devices: Some(crate::hardware::Devices::Cards(vec![0])), ..Default::default() }, ..Default::default() };
        let plan = device_plan(&b, &one, &hw, false);
        assert_eq!(plan.effective.indices, [0], "{plan:?}");
        assert_eq!(plan.env, [("HIP_VISIBLE_DEVICES".to_string(), "0".to_string())], "{plan:?}");
        assert!(!plan.env.iter().any(|(k, _)| k == "CUDA_VISIBLE_DEVICES"), "{plan:?}");
        // a CUDA build keeps the CUDA variable
        let t2 = tempfile::tempdir().unwrap();
        let c = sample_build_with(t2.path(), Backend::Cuda13);
        crate::multigpu::remember_help(
            &c.server_exe,
            crate::multigpu::parse_help("  --layer-split S        the model's layers across the CUDA devices this process sees, in their
                         order: S is auto (by each card's free VRAM) or the first layer of each
                         later card, as 20 or 20,30 (default: the first card alone)
"),
        );
        let plan = device_plan(&c, &one, &poly_pc(), false);
        assert_eq!(plan.env, [("CUDA_DEVICE_ORDER".to_string(), "PCI_BUS_ID".to_string()), ("CUDA_VISIBLE_DEVICES".to_string(), "0".to_string())], "{plan:?}");
    }

    #[test]
    fn engine_arguments_are_the_verified_ones_when_nothing_is_tuned() {
        // no `--conversation-cache-mib` when the person set nothing: the flag is absent, so the engine keeps its own default (the
        // cache off on the builds read for issue #288)
        let t = control::EngineTuning { kv: Some("fp16"), kv_bytes: 2.0, threads: 8, vram_reserve_mib: Some(1536), vram_reserve_from_extra: false, reserve_floor_mib: control::POLY_MIN_VRAM_RESERVE_MIB, conversation_cache: None, ram_keep_gib: Some(8), pool_workers: 0, prefill: Some(256), mmap_experts: true, vision_gpu: false, vision_max_tokens: 300 };
        let j = engine_args(Path::new("s1.gguf"), 1536, &[], &t, None, &[]).join(" ");
        assert_eq!(j, "--model s1.gguf --max-context 1536 --threads 8 --vram-reserve-mib 1536 --kv fp16");
        // a value the person set is passed, and `auto` is passed as the engine's own word
        let set = control::EngineTuning { conversation_cache: Some(ConversationCache::Mib(4096)), ..t };
        assert!(engine_args(Path::new("s1.gguf"), 1536, &[], &set, None, &[]).join(" ").ends_with("--kv fp16 --conversation-cache-mib 4096"));
        let auto = control::EngineTuning { conversation_cache: Some(ConversationCache::Auto), ..t };
        assert!(engine_args(Path::new("s1.gguf"), 1536, &[], &auto, None, &[]).join(" ").ends_with("--conversation-cache-mib auto"));
    }

    #[test]
    fn q8_0_is_polystratas_own_word_and_not_gemma_4s_int8() {
        // The pinned engine 0.1.66 (v0.2.20-poly.12) keeps `q8_0` (the ggml Q8_0 blocks) apart from `int8`/`int8k`,
        // which are Gemma 4's, and refuses `--kv int8` for a Qwen4 model at load (`engine/src/poly/engine.cpp`). A q8_0
        // request must therefore be written as `q8_0` on the engine command line, while Strata keeps its own `int8`.
        let hw = HardwareFacts { ram_total_bytes: 32 << 30, ram_free_bytes: Some(14 << 30), ..Default::default() };
        let o = LaunchOptions { tuning: Tuning { cache_type: Some(CacheType::Q8_0), ..Default::default() }, ..Default::default() };
        let t = control::EngineTuning::for_engine(EngineId::Polystrata, &o, &hw);
        assert_eq!(t.kv, Some("q8_0"), "the request is in the engine's own spelling");
        let args = engine_args(Path::new("s1.gguf"), 1536, &[], &t, None, &[]);
        assert!(args.windows(2).any(|w| w == ["--kv", "q8_0"]), "{args:?}");
        assert!(!args.iter().any(|a| a == "int8"), "int8 is Gemma 4's and would be refused for Qwen4: {args:?}");
        // the context and fit arithmetic use the same word and the same size (1.0625 bytes per element)
        assert_eq!(control::effective_kv_word(EngineId::Polystrata, &o), "q8_0");
        assert_eq!(t.kv_bytes, CacheType::Q8_0.bytes_per_element());
        // Strata's engine takes `int8` for the same choice; the shared tuning still writes its word there
        let s = control::EngineTuning::for_engine(EngineId::Strata, &o, &hw);
        assert_eq!(s.kv, Some("int8"));
    }

    #[test]
    fn a_persons_own_threads_and_vram_reserve_are_the_ones_the_estimate_and_the_engine_use() {
        // `--threads` and `--vram-reserve-mib` are not Plinth-owned for PolyStrata (a person may tune either in their
        // extra arguments). Their value is what the engine reads, so the context and the fit estimate are made with it
        // too, and Plinth writes no second copy beside it. Both the separate and the `--flag=value` spellings are read
        // (the control server splits a joined element into the flag and its value).
        let hw = HardwareFacts { ram_total_bytes: 64 << 30, ram_free_bytes: Some(48 << 30), ..Default::default() };
        for extra in [&["--threads", "6", "--vram-reserve-mib", "2048"][..], &["--threads=6", "--vram-reserve-mib=2048"][..]] {
            let o = LaunchOptions { extra_args: extra.iter().map(|s| s.to_string()).collect(), ..Default::default() };
            let t = control::EngineTuning::for_engine(EngineId::Polystrata, &o, &hw);
            assert_eq!((t.threads, t.vram_reserve_mib, t.vram_reserve_from_extra), (6, Some(2048), true), "{extra:?}");
            let args = engine_args(Path::new("s1.gguf"), 1536, &[], &t, None, &o.extra_args);
            assert_eq!(args.iter().filter(|a| a.starts_with("--threads")).count(), 1, "one flag, theirs: {args:?}");
            assert_eq!(args.iter().filter(|a| a.starts_with("--vram-reserve-mib")).count(), 1, "one flag, theirs: {args:?}");
            if extra[0] == "--threads" {
                assert!(args.windows(2).any(|w| w == ["--threads", "6"]), "{args:?}");
                assert!(args.windows(2).any(|w| w == ["--vram-reserve-mib", "2048"]), "{args:?}");
            }
        }
        // a value nobody set keeps Plinth's own flag and default
        let t = control::EngineTuning::for_engine(EngineId::Polystrata, &LaunchOptions::default(), &hw);
        assert_eq!((t.threads, t.vram_reserve_mib, t.vram_reserve_from_extra), (crate::hardware::physical_cores(), Some(512), false));
        let args = engine_args(Path::new("s1.gguf"), 1536, &[], &t, None, &[]);
        assert!(args.windows(2).any(|w| w == ["--vram-reserve-mib", "512"]), "{args:?}");
    }

    #[test]
    fn a_zero_vram_reserve_is_written_as_zero_and_the_estimate_uses_the_256_the_engine_keeps() {
        // `--vram-reserve-mib 0` is the person's number and stays on the command line, but 0.1.66 raises it to 256 MiB in its
        // loader (`std::max(opt_.vram_reserve_mib, 256)`), so a plan sized with 0 would promise a context the engine cannot
        // hold. The estimate uses the floor and the plan says so; the engine still gets 0.
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let build = crate::qwen4_tests::poly_build(&lib, t.path());
        let a = PolyStrataAdapter::new(lib);
        let hw = HardwareFacts { ram_total_bytes: 64 << 30, ram_free_bytes: Some(48 << 30), ..Default::default() };
        let model = ModelFiles {
            name: "m".into(),
            shards: vec![],
            total_bytes: 700 << 20,
            facts: crate::gguf::GgufFacts { architecture: Some("qwen4exp".into()), block_count: Some(40), context_length: Some(262_144), head_count: Some(16), head_count_kv: Some(2), key_length: Some(256), ..Default::default() },
            companions: vec![],
        };
        let prepared = |tuning: Tuning| Prepared {
            engine: EngineId::Polystrata,
            model: model.clone(),
            options: LaunchOptions { tuning, ..Default::default() },
            build: build.clone(),
            port: 4242,
            fingerprint: "f".into(),
            artifacts: BTreeMap::new(),
        };
        let zero = prepared(Tuning { vram_reserve_mib: Some(0), ..Default::default() });
        let tuning = control::EngineTuning::for_engine(EngineId::Polystrata, &zero.options, &hw);
        assert_eq!((tuning.vram_reserve_mib, tuning.reserve_floor_mib), (Some(0), control::POLY_MIN_VRAM_RESERVE_MIB), "the value is kept, the floor is the engine's own");
        let args = engine_args(Path::new("s1.gguf"), 1536, &[], &tuning, None, &[]);
        assert!(args.windows(2).any(|w| w == ["--vram-reserve-mib", "0"]), "the person's own number is what is written: {args:?}");
        let notes = a.launch_notes(&zero, &hw).join("\n");
        assert!(notes.contains("keeps 256 MiB of video memory free") && notes.contains("smaller `--vram-reserve-mib` (0)"), "the plan says what the engine keeps beside the value it was given: {notes}");
        // Plinth's own 512 is above the floor: no note and no change
        let plain = prepared(Tuning::default());
        assert_eq!(control::EngineTuning::for_engine(EngineId::Polystrata, &plain.options, &hw).reserve_floor_mib, control::POLY_MIN_VRAM_RESERVE_MIB);
        assert!(!a.launch_notes(&plain, &hw).iter().any(|n| n.contains("keeps 256 MiB")), "only a value the engine would raise is worth a note");
    }

    #[test]
    fn nvfp4_is_one_flag_and_the_persons_own_kv_is_not_written_twice() {
        // the native format: exactly one `--kv nvfp4`, at 0.5625 bytes per element (the engine's kv_nvfp4_bytes_per_head)
        let hw = HardwareFacts { ram_total_bytes: 32 << 30, ram_free_bytes: Some(14 << 30), ..Default::default() };
        let o = LaunchOptions { tuning: Tuning { cache_type: Some(CacheType::Nvfp4), ..Default::default() }, ..Default::default() };
        let t = control::EngineTuning::for_engine(EngineId::Polystrata, &o, &hw);
        assert_eq!((t.kv, t.kv_bytes), (Some("nvfp4"), 0.5625));
        let args = engine_args(Path::new("s1.gguf"), 1536, &[], &t, None, &[]);
        assert_eq!(args.iter().filter(|a| *a == "--kv").count(), 1, "{args:?}");
        assert!(args.windows(2).any(|w| w == ["--kv", "nvfp4"]), "{args:?}");
        // their own `--kv q4_0` in the extra arguments: one `--kv`, theirs, last and only once
        let o = LaunchOptions { extra_args: ["--kv", "q4_0"].map(String::from).to_vec(), ..Default::default() };
        let t = control::EngineTuning::for_engine(EngineId::Polystrata, &o, &hw);
        let args = engine_args(Path::new("s1.gguf"), 1536, &[], &t, None, &o.extra_args);
        assert_eq!(args.iter().filter(|a| *a == "--kv").count(), 1, "{args:?}");
        assert!(args.windows(2).any(|w| w == ["--kv", "q4_0"]), "{args:?}");
        assert_eq!(t.kv_bytes, CacheType::Q4_0.bytes_per_element(), "the estimate uses their word");
        // and the same for the conversation cache: one flag, theirs
        let o = LaunchOptions { extra_args: ["--conversation-cache-mib", "2048"].map(String::from).to_vec(), ..Default::default() };
        let t = control::EngineTuning::for_engine(EngineId::Polystrata, &o, &hw);
        let args = engine_args(Path::new("s1.gguf"), 1536, &[], &t, None, &o.extra_args);
        assert_eq!(args.iter().filter(|a| *a == "--conversation-cache-mib").count(), 1, "{args:?}");
        assert!(args.ends_with(&["--conversation-cache-mib".to_string(), "2048".to_string()]), "{args:?}");
    }

    #[test]
    fn extra_arguments_are_appended_after_plinths_own() {
        let t = control::EngineTuning { kv: Some("fp16"), kv_bytes: 2.0, threads: 8, vram_reserve_mib: Some(1536), vram_reserve_from_extra: false, reserve_floor_mib: control::POLY_MIN_VRAM_RESERVE_MIB, conversation_cache: None, ram_keep_gib: Some(8), pool_workers: 0, prefill: Some(256), mmap_experts: true, vision_gpu: false, vision_max_tokens: 300 };
        let j = engine_args(Path::new("s1.gguf"), 1536, &[], &t, None, &["--seed".into(), "7".into()]).join(" ");
        assert!(j.ends_with("--kv fp16 --seed 7"), "{j}");
    }

    #[test]
    fn an_mtp_start_adds_the_draft_vocabulary_and_the_q4_head_before_the_persons_arguments() {
        let t = control::EngineTuning { kv: Some("fp16"), kv_bytes: 2.0, threads: 8, vram_reserve_mib: Some(512), vram_reserve_from_extra: false, reserve_floor_mib: control::POLY_MIN_VRAM_RESERVE_MIB, conversation_cache: None, ram_keep_gib: Some(8), pool_workers: 0, prefill: Some(256), mmap_experts: true, vision_gpu: false, vision_max_tokens: 300 };
        let vocab = Path::new(r"D:\ctl\data\draft_vocab.bin");
        let j = engine_args(Path::new("s1.gguf"), 1536, &[], &t, Some(vocab), &["--seed".into(), "7".into()]).join(" ");
        assert!(j.contains(r"--draft-vocab-file D:\ctl\data\draft_vocab.bin --draft-head-q4"), "{j}");
        assert!(j.ends_with("--draft-head-q4 --seed 7"), "the person's arguments stay last: {j}");
        // a start without the vocabulary file adds neither flag, and is the same command as before the choice existed
        let without = engine_args(Path::new("s1.gguf"), 1536, &[], &t, None, &[]).join(" ");
        assert!(!without.contains("--draft"), "{without}");
    }

    #[test]
    fn the_plan_says_what_drafting_does_and_warns_only_when_the_vocabulary_is_missing() {
        // off adds no step and no warning: a person who turned drafting off gets the plan of that start and nothing else
        assert_eq!(drafting_step(Drafting::Off, false, Some(40)), None);
        assert_eq!(drafting_vocab_warning(Drafting::Off, false), None);
        // auto is the default and the engine's own behaviour: the step says what this file's MTP block means (blk.40 with 41
        // blocks and one next-token layer), and it needs no vocabulary and forces nothing off
        let with_layer = drafting_step(Drafting::Auto, false, mtp_layer(&crate::gguf::GgufFacts { block_count: Some(41), nextn_predict_layers: Some(1), ..Default::default() })).unwrap();
        assert!(with_layer.contains("automatic") && with_layer.contains("blk.40"), "{with_layer}");
        assert_eq!(drafting_vocab_warning(Drafting::Auto, false), None);
        // a file without the MTP block (a GGUF converted with --no-mtp, or a family that has none) is said, never refused
        let without = drafting_step(Drafting::Auto, false, mtp_layer(&crate::gguf::GgufFacts { block_count: Some(48), nextn_predict_layers: None, ..Default::default() })).unwrap();
        assert!(without.contains("no MTP layer") && without.contains("not blocked") && without.contains("nothing is forced off"), "{without}");
        // mtp with the file names it; without it the engine still drafts, and the plan says what is not added
        assert!(drafting_step(Drafting::Mtp, true, Some(40)).unwrap().contains("draft vocabulary"));
        assert_eq!(drafting_vocab_warning(Drafting::Mtp, true), None);
        assert!(drafting_vocab_warning(Drafting::Mtp, false).unwrap().contains("no data/draft_vocab.bin"));
        assert!(drafting_step(Drafting::Mtp, false, None).unwrap().contains("full-vocabulary draft head"));
    }

    #[test]
    fn the_models_own_next_token_block_is_what_auto_finds_or_does_not() {
        // a plain GGUF nextn_predict_layers and block_count make blk.<n>: Qwen4 has 41 blocks and one next-token layer, blk.40
        assert_eq!(mtp_layer(&crate::gguf::GgufFacts { block_count: Some(41), nextn_predict_layers: Some(1), ..Default::default() }), Some(40));
        // no next-token layer, no block count, or a count that is all there is: nothing to draft with, and no panic
        assert_eq!(mtp_layer(&crate::gguf::GgufFacts { block_count: Some(41), nextn_predict_layers: None, ..Default::default() }), None);
        assert_eq!(mtp_layer(&crate::gguf::GgufFacts { block_count: Some(41), nextn_predict_layers: Some(0), ..Default::default() }), None);
        assert_eq!(mtp_layer(&crate::gguf::GgufFacts { block_count: None, nextn_predict_layers: Some(1), ..Default::default() }), None);
        assert_eq!(mtp_layer(&crate::gguf::GgufFacts { block_count: Some(1), nextn_predict_layers: Some(1), ..Default::default() }), Some(0));
    }

    #[test]
    fn old_or_unrecorded_mtp_weights_are_a_warning_never_a_refusal() {
        use crate::mtp::State;
        assert!(mtp_state_warning(State::Old).unwrap().contains("mtp-upgrade"));
        assert!(mtp_state_warning(State::Unknown).unwrap().contains("mtp-check --hash"));
        assert_eq!(mtp_state_warning(State::UpToDate), None);
        assert_eq!(mtp_state_warning(State::NotOurs), None);
    }

    #[test]
    fn the_defaults_are_worked_out_from_this_pc_and_a_setting_wins() {
        // 32 GB installed, 14 GB free: what is left after the OS room is 9 GiB of model kept in RAM, not a fixed 8
        let hw = HardwareFacts { ram_total_bytes: 32 << 30, ram_free_bytes: Some(14 << 30), ..Default::default() };
        let t = control::EngineTuning::for_engine(EngineId::Polystrata, &LaunchOptions::default(), &hw);
        assert_eq!(t.threads, crate::hardware::physical_cores(), "all physical cores unless set");
        assert!(t.threads >= 2);
        assert_eq!((t.vram_reserve_mib, t.conversation_cache, t.kv, t.kv_bytes), (Some(512), None, Some("fp16"), 2.0));
        assert_eq!(t.ram_keep_gib, Some(9));
        // a PC that will not say how much RAM is free keeps the value the verified run used
        let blind = HardwareFacts { ram_total_bytes: 32 << 30, ..Default::default() };
        assert_eq!(control::EngineTuning::for_engine(EngineId::Polystrata, &LaunchOptions::default(), &blind).ram_keep_gib, Some(8));
        // every value a person set wins, and the cache type is the engine's own word for it
        let o = LaunchOptions { tuning: Tuning { cache_type: Some(CacheType::Q8_0), threads: Some(6), vram_reserve_mib: Some(1024), conversation_cache_mib: Some(ConversationCache::Mib(4096)), ram_keep_gib: Some(3), ..Default::default() }, ..Default::default() };
        let t = control::EngineTuning::for_engine(EngineId::Polystrata, &o, &hw);
        assert_eq!((t.kv, t.threads, t.vram_reserve_mib, t.conversation_cache, t.ram_keep_gib), (Some("q8_0"), 6, Some(1024), Some(ConversationCache::Mib(4096)), Some(3)));
        assert_eq!(t.kv_bytes, CacheType::Q8_0.bytes_per_element());
    }

    #[test]
    fn tokenizer_is_found_at_either_nesting_level() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("tokenizer/tokenizer")).unwrap();
        std::fs::write(t.path().join("tokenizer/tokenizer/tokenizer.json"), b"{}").unwrap();
        assert!(resolve_tokenizer(t.path()).unwrap().ends_with("tokenizer/tokenizer") || resolve_tokenizer(t.path()).unwrap().ends_with(r"tokenizer\tokenizer"));
        let u = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(u.path().join("tokenizer")).unwrap();
        std::fs::write(u.path().join("tokenizer/tokenizer.json"), b"{}").unwrap();
        assert!(resolve_tokenizer(u.path()).is_some());
        assert!(resolve_tokenizer(&t.path().join("nothing")).is_none());
    }

    #[test]
    fn a_control_folder_must_be_the_polystrata_fork() {
        let t = tempfile::tempdir().unwrap();
        let c = t.path().join("terminal");
        std::fs::create_dir_all(c.join("serve")).unwrap();
        std::fs::create_dir_all(c.join("tools")).unwrap();
        std::fs::write(c.join("tools/strata_tokenizer.py"), b"x").unwrap();
        std::fs::write(c.join("serve/server.py"), b"plain strata").unwrap();
        assert!(!is_poly_control(&c));
        std::fs::write(c.join("serve/server.py"), b"engine strata-poly here").unwrap();
        assert!(is_poly_control(&c));
    }

    #[test]
    fn probe_warns_about_other_models_and_offers_the_engine() {
        let t = tempfile::tempdir().unwrap();
        let a = PolyStrataAdapter::new(Library::new(t.path()));
        let m = ModelFiles {
            name: "x".into(),
            shards: vec![PathBuf::from("x.gguf")],
            total_bytes: 1,
            facts: crate::gguf::GgufFacts { architecture: Some("gemma4".into()), ..Default::default() },
            companions: vec![],
        };
        let s = a.probe_model(&m, &HardwareFacts::default());
        assert_eq!(s.level, SupportLevel::Unsupported, "no NVIDIA card here, so the hardware gate is what refuses");
        assert!(!s.reasons.iter().any(|r| r.contains("gemma4")), "the model is a warning now: {:?}", s.reasons);
        assert!(s.warnings[0].contains("Only verified with Qwen4-35B-A3B") && s.warnings[0].contains("gemma4"), "{:?}", s.warnings);
        assert!(a.probe_support(&HardwareFacts::default()).reasons[0].contains("only been verified with one model"));
        // with a card that passes the gate, the same model is offered (level is not Unsupported)
        let gpu = crate::hardware::GpuFacts { name: "RTX 5070 Ti".into(), vendor: crate::hardware::GpuVendor::Nvidia, vram_total_mib: 16303, vram_free_mib: None, compute_capability: Some((12, 0)), driver_version: Some("621.40".into()), uuid: None };
        let hw = HardwareFacts { gpus: vec![gpu], ram_total_bytes: 32 << 30, ram_free_bytes: None };
        let s = a.probe_model(&m, &hw);
        assert_ne!(s.level, SupportLevel::Unsupported, "{:?}", s.reasons);
        assert!(s.warnings[0].contains("may not run this model"), "{:?}", s.warnings);
    }

    // ---- pictures: the same reader section as Strata's GGUF route, and no engine argument at all --------------------------

    fn set(t: &Path) -> ModelFiles {
        set_with_nextn(t, None)
    }

    /// The two-shard set the tests start, with or without the model's own next-token layer in the header (`nextn_predict_layers`)
    /// as a real file set has it: the plan reads that to say what `auto` does with this file.
    fn set_with_nextn(t: &Path, nextn: Option<u32>) -> ModelFiles {
        let dir = t.join("model");
        let mut b = crate::gguf::testutil::Builder::new().str("general.architecture", "qwen4exp").u32("qwen4exp.block_count", 41).tensor("blk.0.attn_q.weight");
        if let Some(n) = nextn {
            b = b.u32("qwen4exp.nextn_predict_layers", n);
        }
        let mut bytes = b.build();
        bytes.extend(vec![1u8; 32]);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("set-00001-of-00002.gguf"), &bytes).unwrap();
        std::fs::write(dir.join("set-00002-of-00002.gguf"), &bytes).unwrap();
        ModelFiles::from_gguf(&dir.join("set-00001-of-00002.gguf")).unwrap()
    }

    #[test]
    fn a_start_nobody_tuned_asks_for_auto_and_says_what_the_models_layer_means() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        crate::qwen4_tests::poly_build(&lib, t.path());
        let a = PolyStrataAdapter::new(lib.clone());
        // the default tuning sets nothing, which PolyStrata reads as auto (the engine's own default). A file that carries the MTP
        // block drafts with it, and the plan says so: no argument, no download, no refusal
        let with_layer = set_with_nextn(&t.path().join("with"), Some(1));
        let plan = a.plan(&with_layer, &LaunchOptions::default()).unwrap();
        let step = plan.steps.iter().find(|s| s.starts_with("Speculative decoding")).unwrap_or_else(|| panic!("{:?}", plan.steps));
        assert!(step.contains("automatic") && step.contains("blk.40"), "{step}");
        assert!(step.contains("downloads nothing") && step.contains("no argument"), "{step}");
        assert!(!plan.warnings.iter().any(|w| w.contains("draft_vocab.bin")), "the default adds no vocabulary flag: {:?}", plan.warnings);
        // the same start on a file without the MTP block: the engine runs its normal path, and nothing is blocked or forced off
        let plain = set(&t.path().join("plain"));
        let plan = a.plan(&plain, &LaunchOptions::default()).unwrap();
        let step = plan.steps.iter().find(|s| s.starts_with("Speculative decoding")).unwrap_or_else(|| panic!("{:?}", plan.steps));
        assert!(step.contains("no MTP layer") && step.contains("not blocked") && step.contains("nothing is forced off"), "{step}");
        // only an explicit off takes the step away: the default is never the off start
        let off = LaunchOptions { tuning: Tuning { drafting: Some(Drafting::Off), ..Default::default() }, ..Default::default() };
        let plan = a.plan(&plain, &off).unwrap();
        assert!(!plan.steps.iter().any(|s| s.starts_with("Speculative decoding")), "{:?}", plan.steps);
    }

    #[test]
    fn the_plan_says_whether_pictures_are_on_and_that_the_reader_runs_on_the_cpu() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let build = crate::qwen4_tests::poly_build(&lib, t.path());
        std::fs::write(build.bin_dir.join(crate::vision::READER_EXE), b"reader").unwrap();
        let a = PolyStrataAdapter::new(lib.clone());
        let m = set(t.path());

        // no projector: off, and the plan says what is missing
        let plan = a.plan(&m, &LaunchOptions::default()).unwrap();
        assert!(plan.steps.iter().any(|s| s.starts_with("Images are off:") && s.contains("no vision projector")), "{:?}", plan.steps);
        assert_eq!(plan.options.mmproj, Some(MmprojChoice::Off), "the plan pins \"no pictures\" as a decision");

        // one next to the model: on, read on the CPU by strata-vision.exe in the engine folder, and nothing is added to the engine
        let projector = m.first().parent().unwrap().join("mmproj-BF16.gguf");
        std::fs::write(&projector, crate::gguf::testutil::Builder::new().str("general.architecture", "clip").tensor("t").build()).unwrap();
        let plan = a.plan(&m, &LaunchOptions::default()).unwrap();
        let on = plan.steps.iter().find(|s| s.starts_with("Images are on:")).unwrap_or_else(|| panic!("{:?}", plan.steps));
        assert!(on.contains(crate::vision::READER_EXE) && on.contains("mmproj-BF16.gguf") && on.contains("CPU") && on.contains("no video memory"), "{on}");
        for s in plan.steps.iter().chain(plan.warnings.iter()) {
            assert!(!s.contains("llama.cpp") && !s.contains("does not take image input"), "{s}");
        }
        // and the engine's own arguments say nothing about pictures
        let args = engine_args(m.first(), 1536, &[], &control::EngineTuning::for_engine(EngineId::Polystrata, &LaunchOptions::default(), &HardwareFacts::default()), None, &[]);
        assert!(!args.iter().any(|a| a.starts_with("--vision")), "{args:?}");
    }

    #[test]
    fn the_preview_and_the_launch_pass_the_same_cache_flags() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let build = crate::qwen4_tests::poly_build(&lib, t.path());
        let a = PolyStrataAdapter::new(lib.clone());
        let m = set(t.path());
        let tokenizer = t.path().join("tokenizer");
        std::fs::create_dir_all(&tokenizer).unwrap();
        std::fs::write(tokenizer.join("tokenizer.json"), b"{}").unwrap();
        let preset = a.presets().remove(0);
        let hw = HardwareFacts::default();
        // the arguments the run config carries, for a start (`launch_spec`) and for a preview of the same start
        let run = |o: LaunchOptions| -> Vec<String> {
            let prepared = Prepared {
                engine: EngineId::Polystrata,
                model: m.clone(),
                options: o,
                build: build.clone(),
                port: 4242,
                fingerprint: "f".into(),
                artifacts: BTreeMap::from([("tokenizer".to_string(), tokenizer.clone())]),
            };
            let args = |spec: &LaunchSpec| -> Vec<String> {
                let cfg: serde_json::Value = serde_json::from_str(&spec.files.iter().find(|f| f.name == "strata-run.json").expect("the run config").contents).unwrap();
                cfg["args"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect()
            };
            let start = args(&a.launch_spec(&prepared, &preset, &hw));
            let shown = args(&a.launch_spec_preview(&prepared, &preset, &hw).spec);
            assert_eq!(shown, start, "the preview shows the launch's own arguments");
            start
        };
        // nvfp4 with nothing set for the conversation cache: one `--kv nvfp4`, and no `--conversation-cache-mib` at all (the
        // engine keeps its own default)
        let args = run(LaunchOptions { tuning: Tuning { cache_type: Some(CacheType::Nvfp4), ..Default::default() }, ..Default::default() });
        assert_eq!(args.iter().filter(|a| *a == "--kv").count(), 1, "{args:?}");
        assert!(args.windows(2).any(|w| w == ["--kv", "nvfp4"]), "{args:?}");
        assert!(!args.iter().any(|a| a == "--conversation-cache-mib"), "the engine keeps its own default: {args:?}");
        // their own `--kv` and cache figure: each exactly once, theirs, and last
        let extra = LaunchOptions { extra_args: ["--kv", "q4_0", "--conversation-cache-mib", "2048"].map(String::from).to_vec(), ..Default::default() };
        let args = run(extra);
        assert_eq!(args.iter().filter(|a| *a == "--kv").count(), 1, "{args:?}");
        assert_eq!(args.iter().filter(|a| *a == "--conversation-cache-mib").count(), 1, "{args:?}");
        assert!(args.ends_with(&["--kv".to_string(), "q4_0".into(), "--conversation-cache-mib".into(), "2048".into()]), "{args:?}");
        // a value the person set is passed, and `auto` as the engine's own word
        let set = LaunchOptions { tuning: Tuning { conversation_cache_mib: Some(ConversationCache::Mib(4096)), ..Default::default() }, ..Default::default() };
        assert!(run(set).windows(2).any(|w| w == ["--conversation-cache-mib", "4096"]));
        let auto = LaunchOptions { tuning: Tuning { conversation_cache_mib: Some(ConversationCache::Auto), ..Default::default() }, ..Default::default() };
        assert!(run(auto).windows(2).any(|w| w == ["--conversation-cache-mib", "auto"]));
    }

    #[test]
    fn the_run_config_carries_the_reader_for_shard_1_and_the_engine_arguments_are_unchanged() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let build = crate::qwen4_tests::poly_build(&lib, t.path());
        let a = PolyStrataAdapter::new(lib.clone());
        let m = set(t.path());
        let engine_dir = t.path().join("engine");
        std::fs::create_dir_all(&engine_dir).unwrap();
        let reader = engine_dir.join(crate::vision::READER_EXE);
        std::fs::write(&reader, b"reader").unwrap();
        let projector = t.path().join("mmproj-BF16.gguf");
        std::fs::write(&projector, b"projector").unwrap();
        let tokenizer = t.path().join("tokenizer");
        std::fs::create_dir_all(&tokenizer).unwrap();
        let prepared = Prepared {
            engine: EngineId::Polystrata,
            model: m.clone(),
            options: LaunchOptions::default(),
            build: build.clone(),
            port: 4242,
            fingerprint: "f".into(),
            artifacts: BTreeMap::from([
                ("tokenizer".to_string(), tokenizer),
                (control::VISION_PROJECTOR.to_string(), projector.clone()),
                (control::VISION_READER.to_string(), reader.clone()),
            ]),
        };
        let preset = a.presets().remove(0);
        let spec = a.launch_spec(&prepared, &preset, &HardwareFacts::default());
        let cfg: serde_json::Value = serde_json::from_str(&spec.files.iter().find(|f| f.name == "strata-run.json").unwrap().contents).unwrap();
        assert_eq!(cfg["arch"], "qwen4exp");
        assert!(cfg.get("aliases").is_none(), "PolyStrata's server derives no build from the name: {cfg}");
        // the same section Strata's GGUF route writes: the reader, the projector, shard 1 as its model, on the CPU
        let v = &cfg["vision"];
        assert_eq!(PathBuf::from(v["exe"].as_str().unwrap()), reader);
        assert_eq!(PathBuf::from(v["mmproj"].as_str().unwrap()), projector, "the projector is the model's mmproj, not a summary");
        assert_eq!(PathBuf::from(v["model"].as_str().unwrap()), m.shards[0], "the reader pairs pictures with the GGUF the engine reads");
        assert_eq!((v["gpu"].as_bool(), v["max_tokens"].as_u64()), (Some(false), Some(300)));
        // the engine itself is given no image argument, exactly as before: the same arguments, unchanged
        let args: Vec<String> = cfg["args"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
        assert_eq!(args[..2], ["--model".to_string(), m.shards[0].to_string_lossy().into_owned()], "{args:?}");
        assert!(args.iter().any(|a| a == "--max-context") && args.iter().any(|a| a == "--kv"), "{args:?}");
        assert!(!args.iter().any(|a| a.starts_with("--vision")), "{args:?}");

        // the projector removed after the prepare: no section at all, and the report says why
        std::fs::remove_file(&projector).unwrap();
        let cfg: serde_json::Value = serde_json::from_str(&a.launch_spec(&prepared, &preset, &HardwareFacts::default()).files[0].contents).unwrap();
        assert!(cfg.get("vision").is_none(), "{cfg}");
        assert!(a.launch_notes(&prepared, &HardwareFacts::default()).iter().any(|n| n.contains("Images are off for this start")), "the report says why");
    }

    #[test]
    fn the_default_launch_asks_for_auto_and_only_an_explicit_off_writes_off() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let build = crate::qwen4_tests::poly_build(&lib, t.path());
        let a = PolyStrataAdapter::new(lib.clone());
        let m = set_with_nextn(&t.path().join("model"), Some(1));
        let tokenizer = t.path().join("tokenizer");
        std::fs::create_dir_all(&tokenizer).unwrap();
        std::fs::write(tokenizer.join("tokenizer.json"), b"{}").unwrap();
        let prepared = |tuning: Tuning| Prepared {
            engine: EngineId::Polystrata,
            model: m.clone(),
            options: LaunchOptions { tuning, ..Default::default() },
            build: build.clone(),
            port: 4242,
            fingerprint: "f".into(),
            artifacts: BTreeMap::from([("tokenizer".to_string(), tokenizer.clone())]),
        };
        let preset = a.presets().remove(0);
        let cfg = |p: &Prepared| -> serde_json::Value { serde_json::from_str(&a.launch_spec(p, &preset, &HardwareFacts::default()).files[0].contents).unwrap() };
        let args = |v: &serde_json::Value| -> Vec<String> { v["args"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect() };
        // nothing tuned: auto (the engine's own default), and the arguments name no drafter and no --no-draft
        let p = prepared(Tuning::default());
        let v = cfg(&p);
        assert_eq!((v["drafting"].as_str(), v["qwen4_mtp_mode"].as_str()), (Some("auto"), Some("auto")));
        assert!(v.get("mtp").is_none(), "nothing turns the draft layer off: {v}");
        assert!(!args(&v).iter().any(|x| x.contains("draft")), "{:?}", args(&v));
        assert!(a.launch_notes(&p, &HardwareFacts::default()).iter().any(|n| n.contains("blk.40")), "the launch note says the layer is used");
        // an explicit off is the only start that writes off (and the control server turns that into --no-draft)
        let p = prepared(Tuning { drafting: Some(Drafting::Off), ..Default::default() });
        let v = cfg(&p);
        assert_eq!((v["drafting"].as_str(), v["qwen4_mtp_mode"].as_str()), (Some("off"), Some("off")));
        assert!(!a.launch_notes(&p, &HardwareFacts::default()).iter().any(|n| n.starts_with("Speculative decoding")), "no note for a start with no drafting");
        // an explicit mtp keeps the vocabulary and the 4-bit head when the control folder ships them
        let p = prepared(Tuning { drafting: Some(Drafting::Mtp), ..Default::default() });
        let v = cfg(&p);
        assert_eq!((v["drafting"].as_str(), v["qwen4_mtp_mode"].as_str()), (Some("mtp"), Some("on")));
    }
}
