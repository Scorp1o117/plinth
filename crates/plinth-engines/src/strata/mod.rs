//! Strata adapter, two routes, both verified only with Qwen4-35B-A3B from SC117:
//!
//! * **Native pack**: `strata-q4-lite.exe --model <Compact .strata> --ple-gguf <PLE-Q4 .gguf>`. The
//!   only preparation is converting the four tokenizer files with Strata's own converter (seconds).
//! * **GGUF-derived**: `strata.exe` reading a `trunk40.gguf`, a `pack` folder and an
//!   `expert-profile.bin` that the Strata tools derive from the two UD-Q4_K_XL GGUF shards. These
//!   take hours to build, so this adapter never rebuilds them: it uses stamped copies adopted from
//!   an earlier build ([`StrataAdapter::adopt_gguf`]) and says so when they are missing.
//!
//! Both routes are started through the Python control server (see [`crate::control`]).

use std::path::{Path, PathBuf};

use plinth_core::fingerprint::{Inputs, SourceInput, Status};
use plinth_core::hash::sha256_file;
use serde_json::Value;

pub mod bridge;
pub mod caps_shim;
pub mod components;
pub mod inkling_preview;
pub mod package_host;
pub mod package_policy;
pub mod packages;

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
use crate::qwen4::{self, Gate, GGUF_SHARDS, NATIVE_TOKENIZER};
use crate::supervisor::free_port;
use crate::types::*;

/// Wording of the scope sentence in `probe_support`.
const WHAT: &str = "the Compact pack or the UD-Q4_K_XL GGUF files";

pub(crate) const GATE: Gate = Gate {
    engine: "Strata",
    // Every Windows package Strata v0.2.29 ships for the q4_lite (Qwen4) shape, plus the HIP packages v0.2.28 still serves and
    // the Intel one v0.2.27 serves: v0.2.29 ships no HIP and no SYCL package, so those stay where they were. The driver floors are
    // the feed's own `min_driver` values; the HIP and SYCL packages need a driver, not a CUDA version.
    packages: &[
        (Backend::Cuda13, Some((580, 0))),
        (Backend::Cuda12, Some((576, 2))),
        (Backend::HipRdna2, None),
        (Backend::HipRdna3, None),
        (Backend::HipRdna4, None),
        (Backend::HipIgpu, None), // Linux only
        (Backend::Sycl, None),
    ],
    cards: &[],
    cards_label: "",
};

/// The converter and tools whose hashes are part of the identity of the GGUF-derived files.
pub const GGUF_TOOLS: [&str; 4] = ["qwen4_split_gguf.py", "iq_pack.py", "strata_tokenizer.py", "make_profile.py"];

/// Version of the engine folder in the pinned download (the build is recorded with the folder's own `engine-component.json` version).
pub const ENGINE_VERSION: &str = "0.1.77";
const GGUF_KIND: &str = "gguf";
const TOKENIZER_KIND: &str = "native-tokenizer";

/// A declared architecture other than the one the Qwen4-only splitter was built for. Missing or
/// empty metadata is not a known mismatch and is still handed to the engine's own decision.
fn incompatible_gguf_architecture(model: &ModelFiles) -> Option<&str> {
    model.facts.architecture.as_deref().filter(|arch| !arch.is_empty() && *arch != qwen4::ARCH)
}

fn incompatible_gguf_architecture_error(arch: &str) -> Error {
    Error::Unsupported(format!(
        "Strata's GGUF conversion requires the {} architecture, but this model declares {arch}. No conversion was started.",
        qwen4::ARCH
    ))
}

/// Calls Strata's own tokenizer converter. Arguments: control folder, source folder, output folder.
const TOKENIZER_SCRIPT: &str = "import pathlib,sys\nsys.dont_write_bytecode=True\nt,s,o=map(pathlib.Path,sys.argv[1:])\nsys.path.insert(0,str(t/'tools'))\nfrom strata_tokenizer import extract_hf\nextract_hf(s,o,pre='qwen35')\nprint(o/'tokenizer')\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Native,
    Gguf,
}

pub struct StrataAdapter {
    library: Library,
    /// Only a managed instance sets this after resolving the full installed row.
    exact_build_dir: Option<PathBuf>,
    scan_dirs: Vec<(PathBuf, String)>,
    python: Option<PathBuf>,
    control: Option<PathBuf>,
    downloader: Option<std::sync::Arc<dyn Downloader>>,
    /// Mirrors for the assets an install fetches; the shipped default until a caller with settings hands its list over.
    mirrors: crate::mirrors::EngineMirrors,
}

impl StrataAdapter {
    pub fn new(library: Library) -> Self {
        Self { library, exact_build_dir: None, scan_dirs: vec![], python: None, control: None, downloader: None, mirrors: crate::mirrors::EngineMirrors::defaults() }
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

    /// Python interpreter to record in imported builds (default: a virtual environment in the scanned folder).
    pub fn with_python(mut self, p: impl Into<PathBuf>) -> Self {
        self.python = Some(p.into());
        self
    }

    /// Strata `terminal` folder to record in imported builds.
    pub fn with_control_dir(mut self, p: impl Into<PathBuf>) -> Self {
        self.control = Some(p.into());
        self
    }

    pub fn library(&self) -> &Library {
        &self.library
    }

    /// Read-only Inkling 2 preparation preview candidate (#389). It uses the existing
    /// Strata surface but does not plan, install, start, update or alter the Qwen4 route;
    /// unknown and conflicting manifests are returned explicitly, never guessed.
    pub fn inkling_preparation_preview(
        &self,
        pack: &Path,
        tokenizer_dir: Option<&Path>,
    ) -> std::result::Result<inkling_preview::InklingPreparationLookup, inkling_preview::PreviewError> {
        inkling_preview::inkling_preparation_preview(pack, tokenizer_dir)
    }

    /// Opt-in package inventory. The caller must supply the host trust and
    /// smoke checks. Existing install and launch behavior is unchanged.
    pub fn package_store<'a>(&self, policy: &'a dyn packages::Policy) -> packages::Result<packages::Store<'a>> {
        packages::Store::new(self.library.root(), policy)
    }

    fn pick_build(&self, opts: &LaunchOptions) -> Result<InstalledBuild> {
        let installed = self.installed_for_launch(opts.build.as_ref())?;
        match &opts.build {
            Some(want) => installed.into_iter().find(|b| {
                &b.build == want && self.exact_build_dir.as_ref().is_none_or(|dir| &b.root == dir)
            }),
            None => installed.into_iter().next(),
        }
        .ok_or_else(|| Error::NoBuild { engine: "Strata".into() })
    }

    /// The build whose converted files this model uses. An explicit `opts.build` wins. Otherwise the first installed build
    /// (the active one first) for which the files of this model are usable, so an update whose conversion tools changed does not
    /// strand a model that was converted for the build before; with none usable, the active build (the model will convert for it).
    /// The second value says in a sentence when that is not the active build.
    fn pick_build_for(&self, route: Route, model: &ModelFiles, opts: &LaunchOptions) -> Result<(InstalledBuild, Option<String>)> {
        if opts.build.is_some() {
            return Ok((self.pick_build(opts)?, None));
        }
        let installed = self.installed_for_launch(None)?;
        let first = installed.first().cloned().ok_or_else(|| Error::NoBuild { engine: "Strata".into() })?;
        let usable = |b: &InstalledBuild| match route {
            Route::Gguf => self.gguf_status_for(b, model).is_ok_and(|(_, s)| s.usable()),
            Route::Native => Self::tokenizer_inputs_for(b, Some(model)).and_then(|i| derived::lookup(&self.library, EngineId::Strata, TOKENIZER_KIND, &i)).is_ok_and(|(_, s)| s.usable()),
        };
        if usable(&first) {
            return Ok((first, None));
        }
        match installed.iter().skip(1).find(|b| usable(b)) {
            Some(b) => {
                let why = format!(
                    "Strata {} is the newest build, but the converted files of this model were made for {}, so it runs on {}. Converting for {} would take about an hour and 25 GB; Plinth never does that by itself.",
                    first.build.version, b.build.version, b.build.version, first.build.version
                );
                Ok((b.clone(), Some(why)))
            }
            None => Ok((first, None)),
        }
    }

    /// The identity of the derived files of a build, as `plan` and the update see it.
    pub fn control_version_of(build: &InstalledBuild) -> Result<String> {
        Self::control_version(build)
    }

    /// `strata-control <product version>`: the version part of the identity of derived files. A build an update made from a
    /// control bundle whose conversion tools are byte-identical to the previous build's carries `derived-identity.json`, which names
    /// the identity of that previous build: the files converted for it are exactly what the new tools would make.
    fn control_version(build: &InstalledBuild) -> Result<String> {
        if let Err(why) = crate::build_manifest::recover_pending_record_changes(&build.root) {
            return Err(Error::Unsupported(format!(
                "The build records in {} could not be recovered: {why}. Nothing was started or converted; the record journal is kept there.",
                build.root.display()
            )));
        }
        if let Some(v) = std::fs::read(build.root.join(crate::update::other::IDENTITY_FILE))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|j| j.get("control_version").and_then(|v| v.as_str()).map(str::to_string))
        {
            return Ok(v);
        }
        Self::release_control_version(build)
    }

    /// `strata-control <product version>` as the installed release names itself, before any
    /// `derived-identity.json` inheritance is applied. The external `ready.json` records this
    /// actual release version even when the build's derived cache uses the inherited identity.
    fn release_control_version(build: &InstalledBuild) -> Result<String> {
        let rel = build.components.get("release_json").ok_or_else(|| {
            Error::Unsupported("The Strata build records no release.json of the control folder; its version, and so the identity of derived files, cannot be known.".into())
        })?;
        let (product, _) = control::release_versions(rel).ok_or_else(|| Error::Unsupported(format!("{} cannot be read.", rel.display())))?;
        Ok(format!("strata-control {product}"))
    }

    fn gguf_flags() -> Vec<String> {
        vec!["route=gguf".into(), "trunk=40".into(), "compat-bf16".into(), "experts-bin=false".into(), "profile=40x256".into()]
    }

    /// The identity the GGUF-derived files must have to be used with this build and control tree.
    pub fn gguf_inputs(&self, build: &InstalledBuild) -> Result<Inputs> {
        self.gguf_inputs_for(build, None)
    }

    /// The same identity for one model: the verified file set keeps its published hashes, any other file
    /// is named by its own size and modification time so two models never share converted files.
    pub fn gguf_inputs_for(&self, build: &InstalledBuild, model: Option<&ModelFiles>) -> Result<Inputs> {
        let sources = match model {
            Some(m) => qwen4::conversion_sources(&self.library, m),
            None => qwen4::gguf_sources(),
        };
        self.gguf_inputs_with(build, sources)
    }

    fn gguf_inputs_with(&self, build: &InstalledBuild, mut sources: Vec<SourceInput>) -> Result<Inputs> {
        let env = PyEnv::from_build(build)?;
        let tools = control::tool_shas(&env.control_dir, &GGUF_TOOLS).map_err(|error| {
            if let Error::Io { path, source } = &error {
                // Only a genuinely absent helper gets the installation hint. Confirm absence as
                // well as the error kind; a directory or a locked file keeps its real I/O error.
                if source.kind() == std::io::ErrorKind::NotFound
                    && matches!(std::fs::metadata(path), Err(cause) if cause.kind() == std::io::ErrorKind::NotFound)
                {
                    if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                        return Error::Io {
                            path: path.clone(),
                            source: std::io::Error::new(
                                std::io::ErrorKind::NotFound,
                                format!(
                                    "Strata GGUF preparation requires tools/{name}, which is missing from this Control folder. Use a managed Strata installation in Plinth, or select a complete Control folder. Plinth did not change the imported installation."
                                ),
                            ),
                        };
                    }
                }
            }
            error
        })?;
        for (name, sha) in tools {
            sources.push(SourceInput::new(format!("tool:{name}"), sha));
        }
        Ok(Inputs { engine_id: "strata".into(), engine_version: Self::control_version(build)?, format_version: 1, prep_flags: Self::gguf_flags(), sources })
    }

    /// The conversion that makes the GGUF-derived files from the two shards: the three Strata
    /// tools in the order the prototype ran them. The sizes are measured for the verified file set and upper bounds for any
    /// other file (see [`crate::write_estimate`]).
    pub fn gguf_job(&self, build: &InstalledBuild, model: &ModelFiles) -> Result<Job> {
        // This job uses the Qwen4-only splitter. Reject a known mismatch before
        // estimating writes or constructing a job; cached conversions and the
        // independent PolyStrata route do not pass through this check.
        if let Some(arch) = incompatible_gguf_architecture(model) {
            return Err(incompatible_gguf_architecture_error(arch));
        }
        let env = PyEnv::from_build(build)?;
        let tool = |n: &str| env.tools_dir().join(n).to_string_lossy().into_owned();
        let step = |name: &'static str, label: &str, tool_name: &str, args: &[&str], est: u64, outputs: &[&'static str]| Step {
            name,
            label: label.to_string(),
            program: env.python.clone(),
            args: ["-u".to_string(), tool(tool_name)].into_iter().chain(args.iter().map(|a| a.to_string())).collect(),
            env: vec![],
            est_bytes: est,
            outputs: outputs.to_vec(),
            accept: Accept::ExitZero,
            script: None,
            native: None,
        };
        let shard1 = model.shards[0].to_string_lossy().into_owned();
        // the verified file set has measured sizes; any other file gets the upper bounds of its own tensors
        let (est, write_exact) = crate::write_estimate::strata_gguf_steps(&self.library, model);
        Ok(Job {
            engine: EngineId::Strata,
            kind: GGUF_KIND,
            inputs: self.gguf_inputs_for(build, Some(model))?,
            steps: vec![
                step("trunk", "Cut the 40-layer trunk out of the GGUF (qwen4_split_gguf.py)", "qwen4_split_gguf.py", &["--gguf", &shard1, "--out", "{work}/trunk40.gguf"], est[0], &["trunk40.gguf"]),
                step("pack", "Pack the dense weights and tokenizer (iq_pack.py)", "iq_pack.py", &["--gguf", "{work}/trunk40.gguf", "--out", "{work}/pack", "--compat-bf16"], est[1], &["pack"]),
                step(
                    "profile",
                    "Write the expert profile (make_profile.py)",
                    "make_profile.py",
                    &["--no-base", "--n-layer", "40", "--n-expert", "256", "--out", "{work}/expert-profile.bin"],
                    est[2],
                    &["expert-profile.bin"],
                ),
            ],
            required: vec!["trunk40.gguf", "expert-profile.bin", "pack/dense.bin", "pack/tokenizer/tokenizer.json"],
            sources: qwen4::conversion_files(&self.library, model),
            write_exact,
        verify: None,
        })
    }

    /// The stamped folder of GGUF-derived files for this build, and what its stamp says.
    pub fn gguf_status(&self, build: &InstalledBuild) -> Result<(PathBuf, Status)> {
        self.gguf_status_variants(build)
    }

    /// A converted folder made from either accepted shard-1 digest (before and after the 2026-12-07
    /// MTP re-upload) is this build's folder: look for both, usable first.
    fn gguf_status_variants(&self, build: &InstalledBuild) -> Result<(PathBuf, Status)> {
        let mut best: Option<(PathBuf, Status)> = None;
        for shards in qwen4::gguf_source_variants() {
            let inputs = self.gguf_inputs_with(build, shards)?;
            let (dir, st) = derived::lookup(&self.library, EngineId::Strata, GGUF_KIND, &inputs)?;
            if st.usable() {
                return Ok((dir, st));
            }
            let better = best.as_ref().is_none_or(|(_, b)| matches!(b, Status::Missing) && !matches!(st, Status::Missing));
            if better {
                best = Some((dir, st));
            }
        }
        Ok(best.expect("the verified file set has at least one accepted shard 1 digest"))
    }

    /// The same for one model (see [`Self::gguf_inputs_for`]). The verified file set keeps the
    /// model's own digest in its identity, and both accepted shard-1 variants are this same
    /// model: a conversion adopted under the pre-upgrade digest (an old record), or made before
    /// an in-place MTP upgrade, is reused for the upgraded file instead of asking to convert it.
    /// The model's current identity wins when fresh; otherwise another accepted variant may be
    /// reused while fresh. When neither is fresh, the current identity's own lookup (its result
    /// and folder) is kept so a missing or stale current conversion is never masked by the other.
    pub fn gguf_status_for(&self, build: &InstalledBuild, model: &ModelFiles) -> Result<(PathBuf, Status)> {
        let current_inputs = self.gguf_inputs_for(build, Some(model))?;
        let (current_dir, current_status) = derived::lookup(&self.library, EngineId::Strata, GGUF_KIND, &current_inputs)?;
        if current_status.usable() || qwen4::set_state(&self.library, model) != qwen4::SetState::Verified {
            return Ok((current_dir, current_status));
        }
        for shards in qwen4::gguf_source_variants() {
            let inputs = self.gguf_inputs_with(build, shards)?;
            if inputs == current_inputs {
                continue;
            }
            let (dir, st) = derived::lookup(&self.library, EngineId::Strata, GGUF_KIND, &inputs)?;
            if st.usable() {
                return Ok((dir, st));
            }
        }
        Ok((current_dir, current_status))
    }

    /// The tokenizer inputs of one native pack for the derived folder's fingerprint: the four tokenizer files by their own hashes
    /// (the verified files hash to the published values, so the pinned pack's folder keeps its name), with the converter and
    /// control-package versions. This is the identity of the derived cache alone; what the user approves is the pack, its PLE table
    /// and its tokenizer files, by content ([`qwen4::native_input_identity`]).
    pub(crate) fn tokenizer_inputs_for(build: &InstalledBuild, model: Option<&ModelFiles>) -> Result<Inputs> {
        let env = PyEnv::from_build(build)?;
        let mut sources: Vec<SourceInput> = match model {
            Some(m) => m
                .companions
                .iter()
                .map(|p| {
                    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("tokenizer").to_string();
                    let (sha, _) = sha256_file(p).map_err(|e| Error::Unsupported(format!("could not hash {}: {e}", p.display())))?;
                    Ok(SourceInput::new(format!("tokenizer:{name}"), sha))
                })
                .collect::<Result<Vec<SourceInput>>>()?,
            None => NATIVE_TOKENIZER.iter().map(|p| SourceInput::new(format!("tokenizer:{}", p.file_name()), p.sha256)).collect(),
        };
        for (name, sha) in control::tool_shas(&env.control_dir, &["strata_tokenizer.py"])? {
            sources.push(SourceInput::new(format!("tool:{name}"), sha));
        }
        Ok(Inputs {
            engine_id: "strata".into(),
            engine_version: Self::control_version(build)?,
            format_version: 1,
            prep_flags: vec!["route=native".into(), "artifact=tokenizer".into(), "pre=qwen35".into()],
            sources,
        })
    }

    /// Adopts the GGUF-derived files an earlier build left (a prototype `ready.json`): checks that
    /// they were made from matching source shards (the pinned verified set, or any other model's
    /// shards re-hashed and compared with the record) and the tools and control version in use
    /// now, links them into the library and stamps them. Nothing is rebuilt; an identity that
    /// cannot be confirmed is returned as an error and nothing is stamped or cached.
    pub fn adopt_gguf(&self, ready_json: &Path, verify_output_hash: bool, sink: &dyn Progress) -> Result<AdoptReport> {
        let build = self.pick_build(&LaunchOptions::default())?;
        let ready = Ready::load(ready_json)?;
        let base = self.gguf_inputs(&build)?;

        // identity as recorded by the earlier build
        let str_of = |p: &str| ready.str_at(p).map(str::to_string);
        let product = str_of("/identity/release/product_version").unwrap_or_else(|| "(not recorded)".to_string());
        let recorded_version = format!("strata-control {product}");
        // An update whose Control conversion tools are byte-identical inherits the previous
        // build's cache identity (derived-identity.json), while the external record names the
        // actual installed release. Both name the same conversion; compare it under the inherited
        // cache identity, but only when the record names this build's real release version.
        let identity_version = if recorded_version != base.engine_version
            && Self::release_control_version(&build).ok().as_deref() == Some(recorded_version.as_str())
        {
            base.engine_version.clone()
        } else {
            recorded_version
        };
        let opt = |k: &str| ready.get(&format!("/identity/options/{k}"));
        let profile = opt("profile").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(|n| n.to_string()).collect::<Vec<_>>().join("x")).unwrap_or_default();
        let mut flags = vec!["route=gguf".to_string(), format!("trunk={}", opt("trunk").and_then(Value::as_u64).unwrap_or(0))];
        if opt("compatBf16").and_then(Value::as_bool) == Some(true) {
            flags.push("compat-bf16".into());
        }
        flags.push(format!("experts-bin={}", opt("expertsBin").and_then(Value::as_bool) == Some(true)));
        flags.push(format!("profile={profile}"));
        let recorded_sources = ready.get("/identity/source").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut recorded_tools = Vec::new();
        if let Some(t) = ready.get("/identity/tools").and_then(Value::as_object) {
            for (k, v) in t {
                recorded_tools.push(SourceInput::new(format!("tool:{k}"), v.as_str().unwrap_or("")));
            }
        }
        let mut notes = Vec::new();
        // The prototype's record was written for the pinned verified two-shard set. A ready.json
        // made for another GGUF (same layout, its own content hashes) is adopted under the same
        // rule: the source files must hash to the recorded digests, and the conversion tools and
        // Control version must match this build. The stamped identity uses the content roles the
        // current plan computes for any non-pinned file set.
        let pinned_set = recorded_sources.len() == GGUF_SHARDS.len()
            && recorded_sources.iter().enumerate().all(|(i, rec)| {
                let sha = rec.get("sha256").and_then(Value::as_str).unwrap_or("");
                // An omitted size is an older/minimal record, not proof that this is another file:
                // the published digests identify the fixed set. Only an explicit different size
                // moves the record to the content branch; the pinned branch still checks the file.
                let size_ok = match rec.get("size") {
                    None => true,
                    Some(size) => size.as_u64() == Some(GGUF_SHARDS[i].size),
                };
                qwen4::accepted_hash(i, sha).is_some() && size_ok
            });
        let mut pending_digests: Vec<(PathBuf, (u64, i64), String)> = Vec::new();
        let (mut recorded, mut expected) = if pinned_set {
            let mut sources = Vec::new();
            for (i, rec) in recorded_sources.iter().enumerate() {
                let sha = rec.get("sha256").and_then(Value::as_str).unwrap_or("");
                let accepted = qwen4::accepted_hash(i, sha).expect("pinned_set accepted each digest");
                sources.push(SourceInput::new(format!("weights:shard-{}", i + 1), accepted));
            }
            sources.extend(recorded_tools.iter().cloned());
            let recorded = Inputs { engine_id: "strata".into(), engine_version: identity_version.clone(), format_version: 1, prep_flags: flags, sources };
            // An old record may name the previous accepted shard-1 digest; the initial identity
            // uses the digest it names so the tools/flags/version check runs before hashing. The
            // per-shard confirmation below replaces it with the digest of the file in place.
            let mut expected = base;
            for (i, rec) in recorded_sources.iter().enumerate() {
                let sha = rec.get("sha256").and_then(Value::as_str).unwrap_or("");
                let Some(accepted) = qwen4::accepted_hash(i, sha) else { continue };
                if let Some(s) = expected.sources.iter_mut().find(|s| s.role == format!("weights:shard-{}", i + 1)) {
                    s.sha256 = accepted.to_string();
                }
            }
            (recorded, expected)
        } else {
            if recorded_sources.is_empty() {
                return Err(Error::Unsupported("The record names no source shards; identity not confirmed, nothing stamped.".into()));
            }
            let mut actual = Vec::new();
            let mut recorded_content = Vec::new();
            for (i, rec) in recorded_sources.iter().enumerate() {
                let role = format!("content:shard-{}", i + 1);
                let sha = rec.get("sha256").and_then(Value::as_str).unwrap_or("").to_string();
                if !plinth_core::hash::is_valid_sha256(&sha) {
                    return Err(Error::Unsupported(format!("{role}: the record has no valid SHA-256; identity not confirmed, nothing stamped.")));
                }
                let path = PathBuf::from(rec.get("path").and_then(Value::as_str).unwrap_or(""));
                let have = std::fs::metadata(&path).map(|m| m.len()).map_err(|e| Error::Unsupported(format!("{role}: {} cannot be read ({e}); identity not confirmed, nothing stamped.", path.display())))?;
                let want_size = rec.get("size").and_then(Value::as_u64).unwrap_or(have);
                if have != want_size {
                    return Err(Error::Unsupported(format!("{role}: {} is {have} bytes, the record says {want_size}; identity not confirmed, nothing stamped.", path.display())));
                }
                sink.event(crate::adapter::ProgressEvent {
                    task: format!("hash {role}"),
                    done_bytes: 0,
                    total_bytes: Some(have),
                    message: Some(format!("Hashing {} to confirm it is the source the external conversion was made from", path.display())),
                });
                let before = crate::model_digest::stat(&path);
                let (got, _) = sha256_file(&path).map_err(|e| Error::Unsupported(format!("could not hash {}: {e}", path.display())))?;
                if crate::model_digest::stat(&path) != before || !got.eq_ignore_ascii_case(&sha) {
                    return Err(Error::Unsupported(format!("{role}: {} hashes to {got}, the record says {sha}; identity not confirmed, nothing stamped.", path.display())));
                }
                if let Some(at) = before {
                    pending_digests.push((path.clone(), at, got.clone()));
                }
                notes.push(format!("{role}: re-hashed; equals the digest recorded for the converted files"));
                recorded_content.push(SourceInput::new(role, sha));
                actual.push(SourceInput::new(format!("content:shard-{}", i + 1), got));
            }
            let current_tools: Vec<SourceInput> = base.sources.iter().filter(|s| s.role.starts_with("tool:")).cloned().collect();
            let recorded = Inputs {
                engine_id: "strata".into(),
                engine_version: identity_version.clone(),
                format_version: 1,
                prep_flags: flags,
                sources: recorded_content.into_iter().chain(recorded_tools.iter().cloned()).collect(),
            };
            let expected = Inputs {
                engine_id: base.engine_id.clone(),
                engine_version: base.engine_version.clone(),
                format_version: base.format_version,
                prep_flags: base.prep_flags.clone(),
                sources: actual.into_iter().chain(current_tools).collect(),
            };
            (recorded, expected)
        };

        derived::require_same_identity(EngineId::Strata, GGUF_KIND, &ready, &recorded, &expected)?;
        if pinned_set {
            // the shards the record names must be the pinned files
            for (i, pin) in GGUF_SHARDS.iter().enumerate() {
                let role = format!("weights:shard-{}", i + 1);
                let rec = recorded_sources.get(i).ok_or_else(|| Error::Unsupported(format!("The record names no source for shard {}; identity not confirmed.", i + 1)))?;
                let path = PathBuf::from(rec.get("path").and_then(Value::as_str).unwrap_or(""));
                let rec_sha = rec.get("sha256").and_then(Value::as_str).unwrap_or("");
                // A digest Plinth already computed for this exact version of the file is what the
                // file is now; a record newer than the file cannot turn unpublished bytes into the
                // published file. Accept the other published variant (an MTP upgrade), refuse the rest.
                let confirmed = if let Some(cached) = model_digest::known(&self.library, &path) {
                    let Some(accepted) = qwen4::accepted_hash(i, &cached) else {
                        return Err(Error::Unsupported(format!(
                            "{role}: {} hashes to {cached}, the published file has {}; identity not confirmed, nothing stamped.",
                            path.display(),
                            qwen4::accepted_hashes(i).join(" or ")
                        )));
                    };
                    let have = std::fs::metadata(&path)
                        .map(|m| m.len())
                        .map_err(|e| Error::Unsupported(format!("{role}: {} cannot be read ({e}); identity not confirmed, nothing stamped.", path.display())))?;
                    if have != pin.size {
                        return Err(Error::Unsupported(format!(
                            "{role}: {} is {have} bytes, the published file is {} bytes; identity not confirmed, nothing stamped.",
                            path.display(),
                            pin.size
                        )));
                    }
                    notes.push(format!("{role}: size matches the published file; the digest recorded for this version of the file equals the published hash"));
                    accepted.to_string()
                } else {
                    let c = derived::confirm_source(&role, &path, pin.size, qwen4::accepted_hashes(i), Some(rec_sha), &ready, sink)?;
                    let accepted = qwen4::accepted_hash(i, &c.sha256).expect("confirm_source accepted a published digest");
                    // a digest Plinth computed here is remembered for this version of the file only
                    // after the adoption succeeded; one only read from a record is not remembered.
                    if let Some(at) = c.hashed_at {
                        pending_digests.push((path.clone(), at, accepted.to_string()));
                    }
                    notes.push(format!("{}: {}", c.role, c.how));
                    accepted.to_string()
                };
                // The conversion is stamped for the file that is in place now, not for a stale
                // record digest: an in-place MTP upgrade keeps the verified model but its current
                // file digest is the one plan/status lookup and the next restart use. Both are
                // accepted published variants of the same shard (unchanged 40-layer trunk).
                if !rec_sha.eq_ignore_ascii_case(&confirmed) {
                    notes.push(format!("{role}: the record names {rec_sha}; the file in place has the published MTP-upgraded digest {confirmed}; the stamp uses the file's current digest"));
                }
                if let Some(s) = recorded.sources.iter_mut().find(|s| s.role == role) {
                    s.sha256 = confirmed.clone();
                }
                if let Some(s) = expected.sources.iter_mut().find(|s| s.role == role) {
                    s.sha256 = confirmed.clone();
                }
            }
        }

        // outputs: `<folder>/<relative path>` below the record's folder; every component must be
        // a plain name, so a record cannot link or stamp outside its folder or the derived folder.
        let mut outs: Vec<OutFile> = Vec::new();
        for o in ready.get("/outputs").and_then(Value::as_array).cloned().unwrap_or_default() {
            let raw_name = o.get("name").and_then(Value::as_str).unwrap_or("");
            let name = raw_name.replace('\\', "/");
            let mut parts = name.split('/');
            let top = parts.next().unwrap_or("");
            let rest: Vec<&str> = parts.collect();
            if !safe_output_segment(top) || rest.is_empty() || rest.iter().any(|p| !safe_output_segment(p)) {
                return Err(Error::Unsupported(format!(
                    "Unexpected output name {raw_name:?} in the record: an output must be <folder>/<relative path> with plain path names inside the record's folder; nothing stamped."
                )));
            }
            let mut rel = PathBuf::new();
            let mut from = ready.dir().join(top);
            for part in &rest {
                rel.push(part);
                from.push(part);
            }
            if outs.iter().any(|o| o.rel == rel) {
                return Err(Error::Unsupported(format!("The record lists the output {raw_name:?} more than once; nothing stamped.")));
            }
            outs.push(OutFile {
                from,
                rel,
                size: o.get("size").and_then(Value::as_u64).unwrap_or(0),
                sha256: o.get("sha256").and_then(Value::as_str).map(str::to_string),
            });
        }
        for need in ["trunk40.gguf", "expert-profile.bin", "pack/dense.bin", "pack/tokenizer/tokenizer.json"] {
            if !outs.iter().any(|o| o.rel.to_string_lossy().replace('\\', "/") == need) {
                return Err(Error::Unsupported(format!("The record lists no {need}; the files are incomplete and are not stamped.")));
            }
        }
        let mut report = derived::adopt(&self.library, EngineId::Strata, GGUF_KIND, &recorded, &expected, &ready, &outs, verify_output_hash, notes, sink)?;
        // The source digests are cached only after the adoption succeeded: a refused record leaves
        // no cache entry, folder, link or stamp behind.
        for (path, at, sha) in pending_digests {
            if let Err(e) = model_digest::record_at(&self.library, &path, &sha, model_digest::Origin::Import, at) {
                report.notes.push(format!("{}: content was verified, but its digest could not be cached ({e})", path.display()));
            }
        }
        Ok(report)
    }

    /// The conversion that makes the tokenizer folder of a native pack: Strata's own converter reads the four tokenizer files next
    /// to the pack. It is a [`Job`] like the GGUF route's, so it is planned as derived files (the plan says it needs a conversion,
    /// how much it may write and that the size is an estimate), asks for the user's approval like any other conversion, and runs in
    /// the executor that holds it to the approved write cap, the free-space reserve and the disk budget.
    pub fn native_tokenizer_job(&self, build: &InstalledBuild, model: &ModelFiles) -> Result<Job> {
        let env = PyEnv::from_build(build)?;
        let inputs = Self::tokenizer_inputs_for(build, Some(model))?;
        // the four files are the ones next to this pack; the identity names them by hash
        let source = model.companions.first().and_then(|p| p.parent()).unwrap_or(Path::new(".")).to_path_buf();
        let est = crate::write_estimate::native_tokenizer_bytes(model);
        // The program starts suspended inside the memory-limited job like every conversion program (see `convert::run_step`).
        let step = Step {
            name: "tokenizer",
            label: "Convert the four tokenizer files with Strata's own converter".to_string(),
            program: env.python.clone(),
            args: vec!["-c".to_string(), TOKENIZER_SCRIPT.to_string(), env.control_dir.to_string_lossy().into_owned(), source.to_string_lossy().into_owned(), "{work}".to_string()],
            env: vec![],
            est_bytes: est.bytes,
            outputs: vec!["tokenizer"],
            accept: Accept::ExitZero,
            script: None,
            native: None,
        };
        let sources = model
            .companions
            .iter()
            .map(|p| (format!("tokenizer:{}", p.file_name().and_then(|n| n.to_str()).unwrap_or("tokenizer")), p.clone(), None))
            .collect();
        Ok(Job { engine: EngineId::Strata, kind: TOKENIZER_KIND, inputs, steps: vec![step], required: vec!["tokenizer/tokenizer.json"], sources, write_exact: est.exact, verify: None })
    }

    /// The scan itself: every build it accepts, and every folder that holds an engine executable (or the control server alone)
    /// that it does not, with the reason. Read-only: receipts are read, executables are hashed, and nothing is started.
    fn scan_all(&self) -> (Vec<FoundBuild>, Vec<RejectedBuild>) {
        let mut out: Vec<FoundBuild> = Vec::new();
        let mut rejected: Vec<RejectedBuild> = Vec::new();
        for (root, origin) in &self.scan_dirs {
            let candidates = strata_candidates(root);
            if candidates.is_empty() {
                // the folder holds no engine package: either the Strata desktop app's own install folder (its shell, its control
                // server and the agent harness — the engine package is a separate component), or the control server alone. Either
                // way it is listed with the reason and where the engines are instead of being left out (issue #124).
                let ctl = control::discover_strata_control(root, self.control.as_deref());
                if let Some(exe) = desktop_install_shell(root) {
                    rejected.push(RejectedBuild { engine: EngineId::Strata, root: root.clone(), exe: Some(exe.clone()), origin: origin.clone(), reason: desktop_install_reason(&exe, ctl.as_deref()) });
                } else if let Some(ctl) = ctl {
                    rejected.push(RejectedBuild { engine: EngineId::Strata, root: root.clone(), exe: None, origin: origin.clone(), reason: control_only_reason(&ctl) });
                }
                continue;
            }
            for (dir, exe) in candidates {
                if out.iter().any(|f| f.root == dir) {
                    continue;
                }
                let info = detect_engine(&dir).or_else(|| detect_engine_upstream(&dir)).or_else(|| detect_engine_bare(&dir));
                let Some(info) = info else {
                    // a folder with an engine-shaped executable that no layout accepts: named with the concrete reason rather
                    // than skipped in silence (the #61 expectation, and what a person needs to fix their folder)
                    if !rejected.iter().any(|r| r.root == dir) {
                        rejected.push(RejectedBuild { engine: EngineId::Strata, root: dir.clone(), exe: Some(exe.clone()), origin: origin.clone(), reason: rejection_reason(&dir, &exe) });
                    }
                    continue;
                };
                // the executable the package's own manifest/layout names, not whichever candidate was listed first
                let server_exe = dir.join(&info.exe);
                let mut components = std::collections::BTreeMap::new();
                if let Some(gguf) = &info.gguf_exe {
                    components.insert("gguf_exe".to_string(), dir.join(gguf));
                }
                if let Some(py) = control::discover_python(root, self.python.as_deref()) {
                    components.insert("python".into(), py);
                }
                // An upstream folder carries its control bundle beside the engine or in <scan>/Strata: look in the
                // engine folder first, then the scan root, before giving up (recorded in `missing`, never silent).
                let control_root = [dir.clone(), dir.parent().map(Path::to_path_buf).unwrap_or_else(|| root.clone()), root.clone()];
                let mut ctl_found: Option<PathBuf> = None;
                for cr in &control_root {
                    if let Some(ctl) = control::discover_strata_control(cr, self.control.as_deref()) {
                        ctl_found = Some(ctl);
                        break;
                    }
                }
                if let Some(ctl) = ctl_found {
                    // the control bundle's own interpreter is the one that serves it (a Terminal bundle carries `python/python.exe`)
                    let bundled = crate::install::control_python(&ctl);
                    if bundled.is_file() {
                        components.insert("python".into(), bundled);
                    }
                    if let Some(rel) = control::find_release_json(&ctl) {
                        components.insert("release_json".into(), rel);
                    }
                    components.insert("control_dir".into(), ctl);
                }
                if !components.contains_key("python") {
                    let py_root = control_root.iter().find(|cr| control::discover_python(cr, self.python.as_deref()).is_some()).cloned().unwrap_or_else(|| root.clone());
                    if let Some(py) = control::discover_python(&py_root, self.python.as_deref()) {
                        components.insert("python".into(), py);
                    } else if let Some(py) = control::discover_python(root, self.python.as_deref()) {
                        components.insert("python".into(), py);
                    }
                }
                // A control bundle Plinth installed itself is a complete fallback: its Python and release.json are
                // recorded where they live in the library, so the build can be imported even when the person's own
                // control bundle is elsewhere. (The Python control server the upstream folder names is still preferred
                // when found above.)
                if !components.contains_key("python") {
                    if let Some(sc) = crate::install::strata_control(&self.library) {
                        components.insert("python".into(), sc.python);
                    }
                }
                if !components.contains_key("control_dir") {
                    if let Some(sc) = crate::install::strata_control(&self.library) {
                        components.insert("control_dir".into(), sc.dir.clone());
                        components.entry("release_json".to_string()).or_insert(sc.release_json);
                    }
                }
                if let Some(required) = &info.min_runtime {
                    let actual = components.get("release_json").and_then(|p| control::control_version_from_release(p))
                        .or_else(|| components.get("control_dir").and_then(|d| control::control_version_from_release(&d.join("BUNDLE.json"))));
                    if let Err(why) = check_control_requirement(required, actual.as_deref(), &format!("Strata {} ({})", info.version, info.shape.label())) {
                        if !rejected.iter().any(|r| r.root == dir) {
                            rejected.push(RejectedBuild {
                                engine: EngineId::Strata,
                                root: dir.clone(),
                                exe: Some(exe.clone()),
                                origin: origin.clone(),
                                reason: format!("the package failed validation: {why}"),
                            });
                        }
                        continue;
                    }
                }
                let mut missing: Vec<String> = Vec::new();
                for (k, what) in [("python", "Python interpreter (--python)"), ("control_dir", "control server folder (--control, the Strata terminal folder with serve/server.py)"), ("release_json", "release.json of the control folder (docs/data/release.json or BUNDLE.json)")] {
                    if !components.contains_key(k) {
                        missing.push(what.to_string());
                    }
                }
                out.push(FoundBuild {
                    engine: EngineId::Strata,
                    version: info.version,
                    backend: info.backend,
                    root: dir.to_path_buf(),
                    server_exe,
                    commit: info.commit,
                    origin: origin.clone(),
                    size_bytes: engine_build::tree_size(&dir),
                    components,
                    recognition: Some(info.recognition),
                    missing,
                });
            }
        }
        (out, rejected)
    }
}
/// One plain path component from a prototype record's output name: no parent/current directory,
/// no separator, no drive or stream prefix.
fn safe_output_segment(part: &str) -> bool {
    if part.is_empty() || part == "." || part == ".." || part.contains('/') || part.contains('\\') || part.contains(':') {
        return false;
    }
    let mut comps = Path::new(part).components();
    matches!((comps.next(), comps.next()), (Some(std::path::Component::Normal(_)), None))
}

/// `device_args` is the card (or cards) the engine is told to use, decided by [`device_plan`] from the person's
/// [`HardwareFacts::select_gpus`] choice and the engine's own `--help`: `--device <n>`, or the whole set when this build's help says
/// its `--device` takes several numbers. `t` holds the person's tuning, each value from `settings.json`/the model profile or from
/// Plinth's default. `vision` is the pack's own picture file, passed as `--vision <absolute path>`; the engine reads it itself, and
/// never a bare `--vision` (on `strata-q4-lite` a flag with no file only prints "note: --vision (no file) is accepted and ignored").
pub(crate) fn native_args(pack: &Path, ple: &Path, ctx: u32, device_args: &[String], t: &control::EngineTuning, vision: Option<&Path>, extra: &[String]) -> Vec<String> {
    let mut a: Vec<String> = ["--model".to_string(), pack.to_string_lossy().into_owned(), "--ple-gguf".into(), ple.to_string_lossy().into_owned()].into();
    if control::extra_context(extra).is_none() {
        a.extend(["--max-ctx".into(), ctx.to_string()]);
    }
    a.extend(device_args.iter().cloned());
    if let Some(kv) = t.kv {
        a.extend(["--kv".to_string(), kv.to_string()]);
    }
    if let Some(reserve) = t.vram_reserve_mib.filter(|_| !t.vram_reserve_from_extra) {
        a.extend(["--vram-reserve", &reserve.to_string()].map(String::from));
    }
    if let Some(file) = vision {
        // a value, not a switch: the engine opens the shard itself, so the control server keeps the pair as it is
        a.extend(["--vision".to_string(), absolute(file).to_string_lossy().into_owned()]);
    }
    // the person's own extra arguments, last and verbatim (validated in the plan)
    a.extend(extra.iter().cloned());
    a
}

/// `p` as an absolute path: the engine is started with `cwd` set to the engine's own folder, so a relative picture path would be
/// resolved somewhere else than where Plinth looked.
fn absolute(p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().map(|d| d.join(p)).unwrap_or_else(|_| p.to_path_buf())
    }
}

fn gguf_extra(opts: &LaunchOptions) -> std::borrow::Cow<'_, [String]> {
    let extra = &opts.extra_args;
    if opts.tuning.drafting == Some(Drafting::Off) && control::extra_flag_word(extra, "--spec").is_none() {
        let mut args = extra.clone();
        args.extend(["--spec".into(), "0".into()]);
        std::borrow::Cow::Owned(args)
    } else {
        std::borrow::Cow::Borrowed(extra)
    }
}

/// `device_args` as for [`native_args`]: the GGUF route spreads the model over several cards with the engine's own
/// `--layer-split auto --split-device` when its `--help` documents them (see [`multigpu::gguf_device_args`]), and takes `--gpu <n>`
/// for one card. `t` as there. `vision` appends the bare `--vision` - the flag the control server adds when the run config has a
/// picture reader - and it is appended **last** on purpose: the control server removes it with a walker that eats the following
/// token when it does not start with `--` (`serve/qwen4_kind.py::_without`), so nothing may follow it. That is what
/// [`caps_shim::bare_vision_last`] says for every engine Plinth pins. `ple` is the model's per-layer table file when it has one
/// (issues #62, #165): `None` adds no `--ple-gguf`, and the engine is left to report for itself. A flag in `extra` that one of
/// these values names is left out of Plinth's half: the person's copy follows, last, and the engine gets one value. `--mmap-experts`
/// is there while `t.mmap_experts` says so (Plinth's default) and nobody named it: off leaves the whole flag absent, and the engine
/// then loads every expert into RAM (issue #377).
pub(crate) fn gguf_args(pack_dir: &Path, trunk: &Path, ple: Option<&Path>, profile: &Path, ctx: u32, device_args: &[String], t: &control::EngineTuning, vision: bool, extra: &[String]) -> Vec<String> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let mut a: Vec<String> = vec![
        "--pack".into(),
        s(pack_dir),
        "--native".into(),
        s(trunk),
        "--native-dense-gguf".into(),
        s(trunk),
    ];
    // `--ple-gguf` only when this model really has a per-layer token table to read (issue #165): a model without one is handed
    // to Strata as it is, and the engine's own error is what a user sees if it cannot run it
    if let Some(ple) = ple {
        a.extend(["--ple-gguf".to_string(), s(ple)]);
    }
    a.extend(["--expert-profile".into(), s(profile)]);
    // Plinth writes one value for each of these; a person's own copy in their extra arguments is the one that runs, so Plinth's
    // is left out rather than written twice (the extra list follows this line). The path above is the prepared profile's and stays
    // Plinth's: the model files and the prepared pack are owned inputs.
    let own = |flag: &str| control::extra_flag_word(extra, flag).is_some();
    let own_switch = |flag: &str| extra.iter().any(|a| a == flag || a.starts_with(&format!("{flag}=")));
    if !own("--expert-cache") {
        a.extend(["--expert-cache".into(), "auto".into()]);
    }
    if !own("--spec") {
        a.extend(["--spec".into(), "2".into()]);
    }
    if control::extra_context(extra).is_none() {
        a.extend(["--max-context".into(), ctx.to_string()]);
    }
    a.extend(device_args.iter().cloned());
    // `--kv` and `--conversation-cache-mib` only when Plinth's value is the one that runs: a person's own copy in their extra
    // arguments is passed once, theirs, and Plinth writes none
    if let Some(kv) = t.kv {
        a.extend(["--kv".to_string(), kv.to_string()]);
    }
    if let Some(reserve) = t.vram_reserve_mib.filter(|_| !t.vram_reserve_from_extra) {
        a.extend(["--vram-reserve-mib".into(), reserve.to_string()]);
    }
    if !own("--pool-workers") {
        a.extend(["--pool-workers".into(), t.pool_workers.to_string()]);
    }
    if !own("--prefill") {
        // The converted GGUF engine's server requires a positive chunk. Use the previously measured
        // 256-token launch value rather than leaving the engine's zero default or raising the memory budget.
        a.extend(["--prefill".into(), t.prefill.unwrap_or(256).to_string()]);
    }
    if !own("--ple-io") {
        a.extend(["--ple-io".into(), "direct".into()]);
    }
    if !own("--ram-keep-gib") {
        if let Some(keep) = t.ram_keep_gib {
            a.extend(["--ram-keep-gib".into(), keep.to_string()]);
        }
    }
    // the switch the route has always passed: the expert weights are mapped from the model files through the OS file cache instead
    // of loaded into RAM. A person's off leaves it out, and the engine then loads every expert into RAM (issue #377). A person's own
    // switch in the extra arguments is written once and is the one that runs (the extra list follows this line), so Plinth writes
    // no second copy of it. `own_switch` is #362's helper; the merged rule is Plinth's switch only while the person wants it and
    // named no switch of their own.
    if t.mmap_experts && !own_switch("--mmap-experts") {
        a.push("--mmap-experts".into());
    }
    if let Some(cache) = t.conversation_cache {
        a.extend(["--conversation-cache-mib".to_string(), cache.word()]);
    }
    // the person's own extra arguments go before the bare `--vision` below: the control server removes that flag with a
    // walker that eats the following token when it does not start with `--`, so nothing may follow it (see above)
    a.extend(extra.iter().cloned());
    if vision {
        // a bare flag, last (see the doc comment)
        a.push("--vision".into());
    }
    a
}

/// The decision of a native pack start whose person turned pictures off: the one place that rule lives, so the plan,
/// the prepare and the launch cannot answer differently (issue #282). `None` for every other pairing — automatic and an
/// explicit projector file are the route's own decision.
pub(crate) fn native_off_decision(pairing: &crate::vision::Vision) -> Option<crate::vision::VisionDecision> {
    (pairing.source == crate::vision::VisionSource::Off)
        .then(|| crate::vision::VisionDecision::Off("you turned pictures off for this model, so the engine is started without --vision and this pack runs text only".to_string()))
}

/// The pairing of a **native pack** start. A native pack has no projector file to pair — its picture file is the pack's
/// own companion and needs no reader program — but the person's own choice still counts, and an explicit "off" is passed
/// on to the execution layer instead of being dropped (issue #282). A projector file chosen by hand is not what this
/// route reads (the engine opens the pack's own picture file), and automatic has nothing to look for: both leave the
/// route's own decision alone.
pub(crate) fn native_pairing(choice: Option<&MmprojChoice>) -> crate::vision::Vision {
    match choice {
        Some(MmprojChoice::Off) => crate::vision::Vision { file: None, source: crate::vision::VisionSource::Off, warnings: Vec::new() },
        _ => crate::vision::Vision { file: None, source: crate::vision::VisionSource::None, warnings: Vec::new() },
    }
}

/// What this start does with the model's pictures, from the one pairing Plinth made ([`crate::vision::resolve`]). The GGUF route
/// hands the projector to `strata-vision.exe` through the run config's `"vision"` section, and the control server keeps the bare
/// `--vision` for a build it can place (the family name Plinth writes) or a usable section, and only while the engine says it
/// reads pictures ([`caps_shim::gguf_vision_needs_family_name`], which is the build's own control answering). The native route is
/// [`native_vision_decision`]'s: its engine opens the pack's picture file itself.
pub(crate) fn vision_decision(lib: &Library, build: &InstalledBuild, model: &ModelFiles, pairing: &crate::vision::Vision) -> crate::vision::VisionDecision {
    if qwen4::is_strata_native(model.first()) {
        // The person's own "off" is a choice about this start, and it reaches the execution layer here: a native pack
        // started with pictures off carries no `--vision` at all (issue #282). Automatic and "on" are the route's own
        // decision, as before.
        if let Some(off) = native_off_decision(pairing) {
            return off;
        }
        return native_vision_decision(lib, build, model);
    }
    let key = qwen4::gguf_family_model_name(model);
    let reader = crate::vision::reader_exe(&build.bin_dir);
    // The control is asked only where its answer can change this start: a file whose name Plinth knows keeps its pictures
    // either way (the name is written with them), and a start with no projector or no reader is decided by those files alone.
    // A file outside the three names Plinth knows is not turned text-only on the name alone: the build's own control says whether
    // a usable "vision" section is enough (0.1.75 and newer) or whether only the family name keeps `--vision` (0.1.74.1).
    let needs_name = key.is_none() && pairing.file.is_some() && reader.is_some() && caps_shim::gguf_vision_needs_family_name(lib, build);
    crate::vision::reader_decision(pairing, reader, key, needs_name)
}

/// What this start does with the model's pictures on the **native pack route**. The engine reads the pack's own picture file
/// (`Qwen4-35B-A3B-Vision.strata`, a companion of the pack) when it is named with `--vision <file>`, so there is no reader program
/// and nothing in the run config. Whether this build does that is the build's own fact ([`caps_shim::native_vision`]): the engine says
/// it or a measurement confirms it. Only an explicit negative disables a present companion.
/// Unknown capability and performance differences are disclosed in the plan.
pub(crate) fn native_vision_decision(lib: &Library, build: &InstalledBuild, model: &ModelFiles) -> crate::vision::VisionDecision {
    native_vision_decision_of(&caps_shim::native_vision(lib, build), &|| caps_shim::native_pack(lib, build, model.first()).kept, build, model)
}

/// [`native_vision_decision`] for facts already read: what the decision does with a yes, a no and an unknown from the engine, and then
/// from the control (`kept` is asked only when everything before it says pictures are on, because it runs the control's code).
pub(crate) fn native_vision_decision_of(fact: &crate::caps::Fact, kept: &dyn Fn() -> crate::caps::Fact, build: &InstalledBuild, model: &ModelFiles) -> crate::vision::VisionDecision {
    use crate::hardware::GpuVendor;
    let version = build.build.version.clone();
    if fact.state == crate::caps::Tri::No {
        let said = crate::caps::sentence_of(crate::caps::Cap::NativeVision, fact);
        return crate::vision::VisionDecision::Off(format!("this route's engine does not read pictures: {said}"));
    }
    let said = crate::caps::sentence_of(crate::caps::Cap::NativeVision, fact);
    let mut why = said.strip_prefix("yes: ").unwrap_or(&said).to_string();
    if build.build.backend.gpu_vendor() == Some(GpuVendor::Amd) {
        why.push_str(". Vision may reduce throughput on AMD hardware. Upstream measured 70 to 23 tokens per second on an RX 7900 XT");
    }
    match qwen4::native_vision(model) {
        Some(file) => {
            // the engine reads pictures; whether this build's control passes `--vision` on for this pack is the control's own answer
            let control = kept();
            if control.state == crate::caps::Tri::No {
                let said = crate::caps::sentence_of(crate::caps::Cap::NativeVisionKeptByControl, &control);
                return crate::vision::VisionDecision::Off(format!("the engine reads pictures, but this build's control server drops --vision for this pack: {said}"));
            }
            let kept_why = crate::caps::sentence_of(crate::caps::Cap::NativeVisionKeptByControl, &control);
            let kept_why = kept_why.strip_prefix("yes: ").unwrap_or(&kept_why);
            crate::vision::VisionDecision::InEngine { file: absolute(&file), engine: version, evidence: format!("{why}; and {kept_why}") }
        }
        None => crate::vision::VisionDecision::Off(format!(
            "{} is needed for pictures and is not next to the pack. It comes with the model, from the model's repository ({} {}), so there is nothing for Plinth to download here; put it beside the pack to read pictures",
            qwen4::NATIVE_VISION.file_name(),
            qwen4::NATIVE_VISION_REPO,
            qwen4::NATIVE_VISION_REVISION
        )),
    }
}

/// The picture reader's two files, when this start reads images and both are still there. The prepare refuses a start whose
/// projector or reader is gone (a run config that names a file the control server cannot open ends the start); this is the second
/// look, taken in `launch_spec`, for a file removed in between.
fn vision_files(prepared: &Prepared) -> Option<(PathBuf, PathBuf)> {
    let projector = prepared.artifacts.get(control::VISION_PROJECTOR)?.clone();
    let reader = prepared.artifacts.get(control::VISION_READER)?.clone();
    (projector.is_file() && reader.is_file()).then_some((projector, reader))
}

/// The logical Strata package identity. It is separate from the executable a package actually names as its entrypoint: a
/// unified `q4_lite` package (`features=["strata_on_main"]`) is still Qwen4's q4-lite shape even when its only program is
/// the main `strata[.exe]` executable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrataPackageShape {
    Q4Lite,
    StrataEngine,
}

impl StrataPackageShape {
    pub fn label(self) -> &'static str {
        match self {
            StrataPackageShape::Q4Lite => "q4-lite",
            StrataPackageShape::StrataEngine => "strata-engine",
        }
    }

    fn from_manifest(comp: &Value) -> Option<Self> {
        let shape = comp.get("shape").and_then(Value::as_str).unwrap_or("");
        let id = comp.get("id").and_then(Value::as_str).unwrap_or("");
        if shape == Q4LITE_SHAPE || id == "strata-q4-lite" {
            Some(StrataPackageShape::Q4Lite)
        } else if id == "strata-engine" && shape.is_empty() {
            Some(StrataPackageShape::StrataEngine)
        } else {
            None
        }
    }
}

/// The manifest shape name of Qwen4's q4_lite engine component.
pub(crate) const Q4LITE_SHAPE: &str = "q4_lite";
const COMPONENT_MANIFEST: &str = "engine-component.json";

/// What `engine-component.json` and the files of an engine folder say.
#[derive(Debug)]
pub(crate) struct EngineFolder {
    pub(crate) version: String,
    pub(crate) commit: Option<String>,
    /// The first recognised backend, kept for existing callers and independent import records.
    pub(crate) backend: Backend,
    /// Every backend family the verified manifest declares (a unified HIP archive lists several).
    pub(crate) backends: Vec<Backend>,
    /// The executable the folder's own manifest (or legacy layout) names for Plinth's launch record.
    pub(crate) exe: String,
    /// The GGUF-route program when the package carries two separate programs (`strata[.exe]`); for a unified
    /// `strata_on_main` package the manifest entrypoint itself serves both routes.
    pub(crate) gguf_exe: Option<String>,
    /// Logical package identity, kept apart from `exe` (issue #371 shape conflicts).
    pub(crate) shape: StrataPackageShape,
    /// Upstream `min_runtime`: the oldest Control that may start this package.
    pub(crate) min_runtime: Option<String>,
    /// How the folder was recognised, in one checkable line (issue #61).
    pub(crate) recognition: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EngineProblemKind {
    Layout,
    Validation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EngineProblem {
    pub(crate) kind: EngineProblemKind,
    pub(crate) reason: String,
}

impl EngineProblem {
    fn layout(reason: impl Into<String>) -> Self {
        Self { kind: EngineProblemKind::Layout, reason: reason.into() }
    }
    fn validation(reason: impl Into<String>) -> Self {
        Self { kind: EngineProblemKind::Validation, reason: reason.into() }
    }
}

impl std::fmt::Display for EngineProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

/// Every backend family the manifest declares, in declaration order. Single-backend packages
/// have one entry; a unified Windows HIP archive lists every gfx family its binaries cover.
fn component_backends(comp: &Value, build: &Value) -> Vec<Backend> {
    let get = |key: &str| comp[key].as_str().or_else(|| build[key].as_str());
    let archs = comp["archs"].as_array().or_else(|| build["archs"].as_array());
    match get("backend") {
        Some("cuda12") => vec![Backend::Cuda12],
        Some("cuda13") => vec![Backend::Cuda13],
        Some("cuda") | None => {
            let cuda12 = get("variant") == Some("cuda12") || get("cuda").is_some_and(|v| v.starts_with("12"))
                || archs.is_some_and(|a| a.iter().any(|v| matches!(v.as_str(), Some("sm_60" | "sm_61" | "sm_70"))));
            vec![if cuda12 { Backend::Cuda12 } else { Backend::Cuda13 }]
        }
        // Linux Strix Halo; by gfx1151 alone it would read as RDNA 3.
        Some("hip") if get("variant") == Some("halo") => vec![Backend::HipIgpu],
        Some("hip") => {
            let mut out = Vec::new();
            if let Some(archs) = archs {
                for backend in archs.iter().filter_map(Value::as_str).filter_map(Backend::hip_of_gfx) {
                    if !out.contains(&backend) {
                        out.push(backend);
                    }
                }
            }
            out
        }
        Some("sycl") => vec![Backend::Sycl],
        _ => Vec::new(),
    }
}

fn component_backend(comp: &Value, build: &Value) -> Option<Backend> {
    component_backends(comp, build).into_iter().next()
}

impl EngineFolder {
    /// Whether the verified archive manifest declares `backend` among its gfx families.
    pub(crate) fn declares_backend(&self, backend: Backend) -> bool {
        self.backends.contains(&backend)
    }

    /// Declared backend labels in manifest order, for refusal messages.
    pub(crate) fn backend_list(&self) -> String {
        self.backends.iter().map(|b| b.label()).collect::<Vec<_>>().join(", ")
    }
}

fn host_manifest_platform() -> Option<&'static str> {
    match crate::platform::HostPlatform::host() {
        crate::platform::HostPlatform::Windows => Some("windows-x86_64"),
        crate::platform::HostPlatform::Linux => Some("linux-x86_64"),
        crate::platform::HostPlatform::Other => None,
    }
}

fn platform_exe(platform: &str, stem: &str) -> String {
    if platform.starts_with("windows") {
        format!("{stem}.exe")
    } else {
        stem.to_string()
    }
}

/// A manifest file path must be plain, relative and stay inside the package folder (upstream contract).
fn plain_manifest_path(path: &str) -> bool {
    if path.is_empty() || path.contains('\0') || path.contains('\\') || path.contains(':') {
        return false;
    }
    path.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

struct ManifestFile {
    path: String,
    bytes: u64,
    sha256: String,
}

fn manifest_files(files: &[Value]) -> std::result::Result<Vec<ManifestFile>, EngineProblem> {
    if files.is_empty() {
        return Err(EngineProblem::validation("its engine-component.json lists no files, so there is nothing to check this folder against"));
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::with_capacity(files.len());
    for (i, entry) in files.iter().enumerate() {
        let Some(obj) = entry.as_object() else {
            return Err(EngineProblem::validation(format!("file entry {} in engine-component.json is not an object", i + 1)));
        };
        let Some(path) = obj.get("path").and_then(Value::as_str) else {
            return Err(EngineProblem::validation(format!("file entry {} in engine-component.json has no path", i + 1)));
        };
        if !plain_manifest_path(path) {
            return Err(EngineProblem::validation(format!("unsafe path {path:?} in engine-component.json: every file path must be plain and stay inside the package folder")));
        }
        if !seen.insert(path.to_string()) {
            return Err(EngineProblem::validation(format!("engine-component.json lists {path} twice")));
        }
        let Some(bytes) = obj.get("bytes").and_then(Value::as_u64) else {
            return Err(EngineProblem::validation(format!("{path} has no valid size in engine-component.json")));
        };
        let Some(sha) = obj.get("sha256").and_then(Value::as_str) else {
            return Err(EngineProblem::validation(format!("{path} has no valid SHA-256 in engine-component.json")));
        };
        let sha = sha.to_ascii_lowercase();
        if !plinth_core::hash::is_valid_sha256(&sha) {
            return Err(EngineProblem::validation(format!("{path} has no valid SHA-256 in engine-component.json")));
        }
        out.push(ManifestFile { path: path.to_string(), bytes, sha256: sha });
    }
    Ok(out)
}

fn verify_manifest_files(dir: &Path, entries: &[ManifestFile]) -> std::result::Result<(), EngineProblem> {
    for entry in entries {
        let p = dir.join(&entry.path);
        let md = std::fs::symlink_metadata(&p).map_err(|_| {
            EngineProblem::validation(format!("{} is missing, but the folder's own engine-component.json lists it: this is a partial copy or an interrupted download", entry.path))
        })?;
        if md.file_type().is_symlink() || !md.is_file() {
            return Err(EngineProblem::validation(format!("{} is not a regular file inside the package folder", entry.path)));
        }
        if md.len() != entry.bytes {
            return Err(EngineProblem::validation(format!(
                "{} has size {} bytes, but the folder's own engine-component.json lists size {} bytes, so this is not the package that manifest belongs to",
                entry.path,
                md.len(),
                entry.bytes
            )));
        }
        let (got, _) = plinth_core::hash::sha256_file(&p).map_err(|e| EngineProblem::validation(format!("{} cannot be read: {e}", entry.path)))?;
        if !got.eq_ignore_ascii_case(&entry.sha256) {
            return Err(EngineProblem::validation(format!(
                "{} does not match the SHA-256 the folder's own engine-component.json lists, so the file is not the one that manifest belongs to",
                entry.path
            )));
        }
    }
    Ok(())
}

fn manifest_min_runtime(comp: &Value) -> std::result::Result<Option<String>, EngineProblem> {
    match comp.get("min_runtime") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.trim().is_empty() && version_comparable(s) => Ok(Some(s.clone())),
        Some(_) => Err(EngineProblem::validation("its engine-component.json has an invalid min_runtime")),
    }
}

fn version_comparable(v: &str) -> bool {
    crate::update::issues::compare_versions(v, v).is_some()
}

fn manifest_features(comp: &Value) -> std::result::Result<Vec<String>, EngineProblem> {
    match comp.get("features") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| v.as_str().map(str::to_string).ok_or_else(|| EngineProblem::validation("features in engine-component.json must be a list of strings")))
            .collect(),
        Some(_) => Err(EngineProblem::validation("features in engine-component.json must be a list of strings")),
    }
}

fn manifest_entrypoint(comp: &Value) -> std::result::Result<Option<String>, EngineProblem> {
    match comp.get("entrypoint") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if plain_manifest_path(s) => Ok(Some(s.clone())),
        Some(Value::String(s)) => Err(EngineProblem::validation(format!("unsafe entrypoint {s:?} in engine-component.json"))),
        Some(_) => Err(EngineProblem::validation("engine-component.json has an invalid entrypoint")),
    }
}

fn validate_manifest_platform(value: &Value, expected: &str) -> std::result::Result<(), EngineProblem> {
    let Some(actual) = value.as_str().filter(|s| !s.is_empty()) else {
        return Err(EngineProblem::validation("engine-component.json has an invalid platform"));
    };
    if actual != expected {
        return Err(EngineProblem::validation(format!(
            "the package is for the {actual} platform, not this PC's {expected} platform"
        )));
    }
    Ok(())
}

/// Checks Control's own version against an upstream engine manifest's `min_runtime` ("the oldest Control that may start it").
pub(crate) fn check_control_requirement(required: &str, actual: Option<&str>, what: &str) -> std::result::Result<(), String> {
    if !version_comparable(required) {
        return Err(format!("{what} declares an invalid Control min_runtime {required:?}"));
    }
    let Some(actual) = actual.filter(|s| !s.trim().is_empty()) else {
        return Err(format!("{what} requires Control {required} or newer, but its Control version cannot be read"));
    };
    match crate::update::issues::compare_versions(actual, required) {
        Some(std::cmp::Ordering::Equal | std::cmp::Ordering::Greater) => Ok(()),
        Some(std::cmp::Ordering::Less) => Err(format!("{what} requires Control {required} or newer, but this Control is {actual}")),
        None => Err(format!("{what} requires Control {required} or newer, but the Control version {actual:?} cannot be compared")),
    }
}

/// The Control version recorded in a build's release file or Control folder.
pub(crate) fn build_control_version(build: &InstalledBuild) -> Option<String> {
    if let Some(v) = build.components.get("release_json").and_then(|p| crate::control::control_version_from_release(p)) {
        return Some(v);
    }
    build.components.get("control_dir").and_then(|dir| {
        crate::control::control_version_from_release(&dir.join("BUNDLE.json"))
            .or_else(|| crate::control::control_version_from_release(&dir.join("docs").join("data").join("release.json")))
    })
}

/// Reads the manifest's `min_runtime` for a build or folder, when an `engine-component.json` is present.
pub(crate) fn manifest_min_runtime_of(root: &Path, exe: &Path) -> std::result::Result<Option<String>, String> {
    let mut candidates = vec![root.join(COMPONENT_MANIFEST)];
    if let Some(parent) = exe.parent() {
        let p = parent.join(COMPONENT_MANIFEST);
        if p != candidates[0] {
            candidates.push(p);
        }
    }
    let Some(path) = candidates.into_iter().find(|p| p.is_file()) else { return Ok(None) };
    let raw = std::fs::read(&path).map_err(|e| format!("{} cannot be read: {e}", path.display()))?;
    let comp: Value = serde_json::from_slice(&raw).map_err(|e| format!("{} is not valid JSON: {e}", path.display()))?;
    manifest_min_runtime(&comp).map_err(|p| p.reason)
}

/// Verifies a recorded build against its package manifest and its Control companion. Builds with no manifest (legacy
/// fixtures and old installs) keep their previous behaviour; every manifest-bearing build must name an executable that is
/// the manifest's entrypoint for its recognised layout and must satisfy `min_runtime` with its actual Control version.
pub(crate) fn verify_build_requirement(build: &InstalledBuild) -> Result<()> {
    if let Err(why) = crate::build_manifest::recover_pending_record_changes(&build.root) {
        return Err(Error::Unsupported(format!(
            "The build records in {} could not be recovered: {why}. Nothing was started; the record journal is kept there.",
            build.root.display()
        )));
    }
    let Some(manifest) = components::manifest_of(build) else { return Ok(()) };
    // Old synthetic records (and tests of the control's folder view) may carry a minimal legacy receipt with no identity,
    // schema, entrypoint or file list; it describes no package layout and is left to the legacy build-record checks.
    let legacy_minimal = std::fs::read(&manifest)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .is_some_and(|comp| {
            comp.get("schema_version").is_none()
                && comp.get("id").is_none()
                && comp.get("entrypoint").is_none()
                && comp.get("files").and_then(Value::as_array).is_some_and(|files| files.is_empty())
        });
    if legacy_minimal {
        return Ok(());
    }
    let dir = manifest.parent().unwrap_or(&build.root);
    let info = match detect_engine_checked(dir) {
        Ok(info) => info,
        Err(q4) => match detect_engine_upstream_checked(dir) {
            Ok(info) => info,
            Err(up) => {
                let id = std::fs::read(&manifest).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                    .and_then(|j| j.get("id").and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
                let problem = if id == "strata-engine" { up } else { q4 };
                let kind = match problem.kind {
                    EngineProblemKind::Layout => "unsupported package layout",
                    EngineProblemKind::Validation => "validation failed",
                };
                return Err(Error::Unsupported(format!("The Strata build in {} failed its manifest check ({kind}): {}", build.root.display(), problem.reason)));
            }
        },
    };
    let expected = dir.join(&info.exe);
    if info.shape == StrataPackageShape::Q4Lite && (build.server_exe.file_name() != expected.file_name() || !build.server_exe.is_file()) {
        return Err(Error::Unsupported(format!(
            "The Strata build in {} records {} but its engine-component.json names the entrypoint {}; the build was not used.",
            build.root.display(),
            build.server_exe.display(),
            expected.display()
        )));
    }
    if let Some(required) = &info.min_runtime {
        let actual = build_control_version(build);
        check_control_requirement(required, actual.as_deref(), &format!("Strata {} ({})", info.version, info.shape.label()))
            .map_err(|why| Error::Unsupported(format!("The Strata build in {} does not satisfy its Control requirement: {why}.", build.root.display())))?;
    }
    Ok(())
}

pub(crate) fn build_has_manifest(build: &InstalledBuild) -> bool {
    components::manifest_of(build).is_some()
}

/// Recognises one Strata engine package for `platform`: the legacy dual-program q4-lite layout (both programs listed and
/// verified) or the official unified main-program q4_lite layout (`schema_version=2`, id/name `strata-q4-lite`,
/// `shape=q4_lite`, `features=["strata_on_main"]`, platform and manifest entrypoint matching, every listed file verified).
pub(crate) fn detect_engine_for_platform(dir: &Path, platform: &str) -> std::result::Result<EngineFolder, EngineProblem> {
    let raw = std::fs::read(dir.join(COMPONENT_MANIFEST))
        .map_err(|_| EngineProblem::validation("its engine-component.json is missing or cannot be read"))?;
    let comp: Value = serde_json::from_slice(&raw)
        .map_err(|e| EngineProblem::validation(format!("its engine-component.json cannot be read as a component manifest ({e})")))?;
    let schema = comp.get("schema_version").and_then(Value::as_u64);
    if let Some(s) = schema {
        if s != 2 {
            return Err(EngineProblem::validation(format!("its engine-component.json uses unsupported schema_version {s}")));
        }
    }
    let files = comp
        .get("files")
        .and_then(Value::as_array)
        .ok_or_else(|| EngineProblem::validation("its engine-component.json lists no files, so there is nothing to check this folder against"))?;
    let entries = manifest_files(files)?;
    let version = comp
        .get("version")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| EngineProblem::validation("its engine-component.json names no version, so it does not identify a package"))?
        .to_string();
    let id = comp.get("id").and_then(Value::as_str).unwrap_or("");
    let name = comp.get("name").and_then(Value::as_str);
    let shape = comp.get("shape").and_then(Value::as_str).unwrap_or("");
    let entrypoint = manifest_entrypoint(&comp)?;
    let features = manifest_features(&comp)?;
    let min_runtime = manifest_min_runtime(&comp)?;
    let build: Value = std::fs::read(dir.join("BUILD.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
    let backends = component_backends(&comp, &build);
    let Some(&backend) = backends.first() else {
        return Err(EngineProblem::validation("its engine-component.json does not describe a backend or architecture Plinth recognises"));
    };
    let q4_program = platform_exe(platform, "strata-q4-lite");
    let strata_program = platform_exe(platform, "strata");
    let find_exe = |stem: &str| -> std::result::Result<Option<String>, EngineProblem> {
        let names = [format!("{stem}.exe"), stem.to_string()];
        let hits: Vec<String> = entries.iter().map(|e| e.path.clone()).filter(|p| names.iter().any(|n| n == p)).collect();
        if hits.len() > 1 {
            return Err(EngineProblem::validation(format!(
                "engine-component.json lists both {} and {}; the executable entry is ambiguous",
                hits[0], hits[1]
            )));
        }
        Ok(hits.into_iter().next())
    };
    let q4_name = find_exe("strata-q4-lite")?;
    let strata_name = find_exe("strata")?;
    if id == "strata-engine" {
        return Err(EngineProblem::layout("engine-component.json is the strata-engine package, not a q4_lite package"));
    }
    if !(id.is_empty() || id == "strata-q4-lite") || name.is_some_and(|n| n != "strata-q4-lite") {
        return Err(EngineProblem::layout(format!(
            "the package layout is not one Plinth recognises: engine-component.json names id {id:?} (name {name:?}), not the q4_lite component; the legacy layout needs {q4_program} and {strata_program}"
        )));
    }
    if let Some(sh) = comp.get("shape") {
        let sh = sh.as_str().ok_or_else(|| EngineProblem::validation("its engine-component.json has an invalid shape field"))?;
        if !sh.is_empty() && sh != Q4LITE_SHAPE {
            return Err(EngineProblem::layout(format!("engine-component.json names shape {sh:?}, not {Q4LITE_SHAPE:?}")));
        }
    }
    verify_manifest_files(dir, &entries)?;
    let commit = build.get("commit").and_then(Value::as_str).map(str::to_string);
    if let Some(q4_name) = q4_name {
        let Some(strata_name) = strata_name else {
            return Err(EngineProblem::layout(format!(
                "the package layout is not one Plinth recognises: engine-component.json lists {q4_name} without the {strata_program} program; the legacy dual-program layout needs both {q4_program} and {strata_program}"
            )));
        };
        if let Some(plat) = comp.get("platform") {
            validate_manifest_platform(plat, platform)?;
        }
        if let Some(ep) = &entrypoint {
            if ep != &strata_name {
                return Err(EngineProblem::validation(format!(
                    "entrypoint {ep} does not match the main Strata program {strata_name} listed by the manifest"
                )));
            }
        }
        let _ = &features;
        return Ok(EngineFolder {
            version,
            commit,
            backend,
            backends,
            exe: q4_name,
            gguf_exe: Some(strata_name),
            shape: StrataPackageShape::Q4Lite,
            min_runtime,
            recognition: "strata-q4-lite: engine-component.json receipt (size and SHA-256 of every listed file match the folder's own manifest; both programs present)".into(),
        });
    }
    let features_ok = features.iter().any(|f| f == "strata_on_main");
    if schema != Some(2) || shape != Q4LITE_SHAPE || !features_ok {
        return Err(EngineProblem::layout(format!(
            "the package layout is not one Plinth recognises: engine-component.json lists {strata_program} without {q4_program}; a unified q4_lite package must declare schema_version 2, id/name strata-q4-lite, shape q4_lite, features [strata_on_main], platform {platform} and entrypoint {strata_program} (the legacy dual-program layout also needs {q4_program})"
        )));
    }
    let Some(plat) = comp.get("platform") else {
        return Err(EngineProblem::validation(format!("its engine-component.json has no platform; this PC is {platform}")));
    };
    validate_manifest_platform(plat, platform)?;
    let Some(ep) = entrypoint else {
        return Err(EngineProblem::validation("its engine-component.json has no entrypoint"));
    };
    if !entries.iter().any(|e| e.path == ep) {
        return Err(EngineProblem::validation(format!("entrypoint {ep} is not a file the manifest lists")));
    }
    if ep != strata_program || strata_name.as_deref() != Some(ep.as_str()) {
        return Err(EngineProblem::validation(format!(
            "entrypoint {ep} is not the main Strata program {strata_program} this unified q4_lite layout requires"
        )));
    }
    Ok(EngineFolder {
        version,
        commit,
        backend,
        backends,
        exe: ep.clone(),
        gguf_exe: Some(ep),
        shape: StrataPackageShape::Q4Lite,
        min_runtime,
        recognition: format!(
            "strata-q4-lite (unified main entry point): engine-component.json declares shape q4_lite, features [strata_on_main], platform {platform}, and every listed file's size and SHA-256 matches"
        ),
    })
}

pub(crate) fn detect_engine_checked(dir: &Path) -> std::result::Result<EngineFolder, EngineProblem> {
    let Some(platform) = host_manifest_platform() else {
        return Err(EngineProblem::validation("this host platform is not one Plinth has Strata packages for"));
    };
    detect_engine_for_platform(dir, platform)
}

/// Recognises the Strata engine folder: a verified manifest layout (legacy dual-program q4-lite or official unified
/// `strata_on_main` q4_lite). Kept as the `Option` detector for callers that only need acceptance; use
/// [`detect_engine_checked`] where the reason (layout vs validation) matters.
pub(crate) fn detect_engine(dir: &Path) -> Option<EngineFolder> {
    detect_engine_checked(dir).ok()
}

/// Recognises an upstream Strata folder (issue #61): the generic `strata-engine` package (for example 0.1.56), whose
/// `engine-component.json` is the release's own signed manifest (`schema_version` 2, `id` `strata-engine`) and whose
/// `entrypoint` is `strata.exe` (`strata` on Linux) — the GGUF-route engine Plinth starts. Its files carry their own sizes
/// and SHA-256 in that manifest, and every one of them is checked here exactly as the q4-lite receipt is checked. The hub
/// route above ([`detect_engine`]) is unchanged: a build Plinth downloads itself is still held to the pinned package. Plinth
/// never verifies the manifest's ed25519 signature (it has no key for it), so the record says only what was checked: the
/// folder's own manifest matches its files.
///
/// Upstream has, at times, shipped the same shape without a manifest at all; that route is [`detect_engine_bare`].
pub(crate) fn detect_engine_upstream_checked(dir: &Path) -> std::result::Result<EngineFolder, EngineProblem> {
    let raw = std::fs::read(dir.join(COMPONENT_MANIFEST))
        .map_err(|_| EngineProblem::validation("its engine-component.json is missing or cannot be read"))?;
    let comp: Value = serde_json::from_slice(&raw)
        .map_err(|e| EngineProblem::validation(format!("its engine-component.json cannot be read as a component manifest ({e})")))?;
    if comp.get("schema_version").and_then(Value::as_u64) != Some(2) {
        return Err(EngineProblem::layout("its engine-component.json is not the schema 2 strata-engine layout"));
    }
    let shape = comp.get("shape").and_then(Value::as_str).unwrap_or("");
    if comp.get("id").and_then(Value::as_str) != Some("strata-engine")
        || comp.get("name").and_then(Value::as_str).is_some_and(|n| n != "strata-engine")
        || !shape.is_empty()
    {
        return Err(EngineProblem::layout("its engine-component.json is not the strata-engine package layout"));
    }
    let files = comp
        .get("files")
        .and_then(Value::as_array)
        .ok_or_else(|| EngineProblem::validation("its engine-component.json lists no files"))?;
    let entries = manifest_files(files)?;
    let Some(exe) = manifest_entrypoint(&comp)? else {
        return Err(EngineProblem::validation("its engine-component.json has no entrypoint"));
    };
    if !is_strata_entrypoint(&exe) {
        return Err(EngineProblem::validation(format!("entrypoint {exe} is not the Strata engine program")));
    }
    if !entries.iter().any(|e| e.path == exe) {
        return Err(EngineProblem::validation(format!("entrypoint {exe} is not a file the manifest lists")));
    }
    verify_manifest_files(dir, &entries)?;
    let version = comp
        .get("version")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| EngineProblem::validation("its engine-component.json names no version"))?
        .to_string();
    let min_runtime = manifest_min_runtime(&comp)?;
    let build: Value = std::fs::read(dir.join("BUILD.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
    let backends = component_backends(&comp, &build);
    let Some(&backend) = backends.first() else {
        return Err(EngineProblem::validation("its engine-component.json does not describe a backend or architecture Plinth recognises"));
    };
    Ok(EngineFolder {
        version,
        commit: build.get("commit").and_then(Value::as_str).map(str::to_string),
        backend,
        backends,
        exe,
        gguf_exe: None,
        shape: StrataPackageShape::StrataEngine,
        min_runtime,
        recognition: "strata-engine (upstream): the folder's own signed engine-component.json lists every file, and each file's size and SHA-256 match it".into(),
    })
}

pub(crate) fn detect_engine_upstream(dir: &Path) -> Option<EngineFolder> {
    detect_engine_upstream_checked(dir).ok()
}

/// Recognises a bare upstream Strata folder with no `engine-component.json` (issue #61): `strata.exe` beside the reader
/// and the CUDA runtime DLLs its `BUILD.json` was built for. Identity rests on the version `BUILD.json` reports, the
/// entrypoint the folder's layout names, and the presence of the files that shape needs next to it — nothing is hashed
/// against a pin, because there is no manifest to hash against. The record says so, so a reader can weigh it.
///
/// The backend comes from `BUILD.json` (`cuda` + `cuda` version, or `vision` / `archs`), never guessed from a DLL name:
/// a folder whose BUILD.json names no recognised backend is not recognised.
pub(crate) fn detect_engine_bare(dir: &Path) -> Option<EngineFolder> {
    let exe = ["strata.exe", "strata"].into_iter().find(|n| dir.join(n).is_file())?;
    crate::vision::reader_exe(dir)?;
    let build: Value = serde_json::from_slice(&std::fs::read(dir.join("BUILD.json")).ok()?).ok()?;
    let version = build.get("version")?.as_str()?.to_string();
    if version.is_empty() {
        return None;
    }
    // The CUDA runtime this build was compiled for must sit beside the exe, or the engine cannot start.
    let cuda = build.get("cuda").and_then(Value::as_str).unwrap_or("");
    let major = cuda.split('.').next().and_then(|s| s.parse::<u32>().ok());
    match major {
        Some(m @ (12 | 13)) if cuda_runtime_beside(dir, m) => {}
        _ => return None,
    }
    let archs: Vec<String> = build.get("archs").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    let (backend, backends) = match (build.get("backend").and_then(Value::as_str), build.get("vision").and_then(Value::as_str)) {
        (Some("cuda"), _) => {
            let b = match major {
                Some(12) => Backend::Cuda12,
                Some(13) => Backend::Cuda13,
                _ => return None,
            };
            (b, vec![b])
        }
        (_, Some(v)) if v.starts_with("gpu-cuda") => {
            let b = match v.rsplit("cuda").next().and_then(|s| s.parse::<u32>().ok()).or(major) {
                Some(12) => Backend::Cuda12,
                Some(13) => Backend::Cuda13,
                _ => return None,
            };
            (b, vec![b])
        }
        (Some("hip"), _) => {
            let mut list = Vec::new();
            for b in archs.iter().filter_map(|a| Backend::hip_of_gfx(a)) {
                if !list.contains(&b) {
                    list.push(b);
                }
            }
            let backend = *list.first()?;
            (backend, list)
        }
        _ => return None,
    };
    Some(EngineFolder {
        commit: build.get("commit").and_then(Value::as_str).map(str::to_string),
        version,
        backend,
        backends,
        exe: exe.into(),
        gguf_exe: None,
        shape: StrataPackageShape::StrataEngine,
        min_runtime: None,
        recognition: format!("strata-engine (upstream, no manifest): {exe} sits beside its reader and the CUDA runtime BUILD.json names (version 0.1.56-style layout); no manifest hashes were available to check"),
    })
}

/// `strata.exe`, or `strata` on Linux.
fn is_strata_entrypoint(name: &str) -> bool {
    name == "strata.exe" || name == "strata"
}

/// `cudart64_N.dll`, or `libcudart.so.N` on Linux.
fn cuda_runtime_name(major: u32) -> String {
    if crate::platform::HostPlatform::host() == crate::platform::HostPlatform::Linux {
        format!("libcudart.so.{major}")
    } else {
        format!("cudart64_{major}.dll")
    }
}

/// Whether `dir` holds that CUDA runtime under either name.
fn cuda_runtime_beside(dir: &Path, major: u32) -> bool {
    if dir.join(format!("cudart64_{major}.dll")).is_file() {
        return true;
    }
    let so = format!("libcudart.so.{major}");
    std::fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
        let n = e.file_name();
        let n = n.to_string_lossy();
        (n == so.as_str() || n.starts_with(&format!("{so}."))) && e.path().is_file()
    })
}

/// The executable candidates the scan looks at, one per folder: the Qwen engine's own `strata-q4-lite.exe` (three folders below
/// a Strata data folder: `<components>/engine/<package>/`) and `strata.exe` (the engine a start runs through the control server).
///
/// Nothing else is searched: the shape engines Strata also installs (`components/shapes/<shape>/engine/<package>/`, for example
/// `strata-inkling.exe`) are other programs with their own model families, and Plinth has no adapter that starts them, so a
/// folder of theirs is not invented as a Strata build here.
fn strata_candidates(root: &Path) -> Vec<(PathBuf, PathBuf)> {
    let mut candidates: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut push = |exe: PathBuf| {
        let Some(dir) = exe.parent().map(Path::to_path_buf) else { return };
        if !candidates.iter().any(|(d, _)| *d == dir) {
            candidates.push((dir, exe));
        }
    };
    for exe in engine_build::find_files(root, "strata-q4-lite.exe", 4).into_iter().chain(engine_build::find_files(root, "strata-q4-lite", 4)) {
        push(exe);
    }
    for exe in engine_build::find_files(root, "strata.exe", 4).into_iter().chain(engine_build::find_files(root, "strata", 4)) {
        push(exe);
    }
    candidates
}

/// Where the Strata app and the Terminal install their engine packages, for a folder that holds only the control server:
/// `<components>/engine` (the component folder `STRATA_COMPONENTS_DIR` can move).
fn components_engine_hint() -> Option<PathBuf> {
    if crate::platform::HostPlatform::host() == crate::platform::HostPlatform::Linux {
        let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share")))?;
        Some(data.join("strata").join("components").join("engine"))
    } else {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
        Some(local.join("Strata").join("components").join("engine"))
    }
}

/// The reason a folder that holds Strata's control server but no engine package is listed instead of accepted.
fn control_only_reason(ctl: &Path) -> String {
    format!(
        "This folder holds Strata's own control server ({}), but no engine package: the engine is a package of its own and Plinth starts it through that control server. {}",
        ctl.display(),
        where_engines_sentence()
    )
}

/// Where Strata keeps its engine packages, as one sentence for a folder that has none.
fn where_engines_sentence() -> String {
    match components_engine_hint() {
        Some(p) => format!("{}; add that folder as an engine folder instead.", engines_live_in(&p.display().to_string())),
        None => "The Strata app and the Terminal keep their engine packages in their own component folder (the one STRATA_COMPONENTS_DIR names); add that folder as an engine folder instead.".to_string(),
    }
}

/// The one place the engine package folder is named, with the layout inside it.
fn engines_live_in(dir: &str) -> String {
    let sep = std::path::MAIN_SEPARATOR;
    format!(
        "The Strata app and the Terminal install engine packages in {dir}{sep}<version>-<platform>-<backend>{sep} (a folder with engine-component.json, {} and the GPU runtime libraries)",
        crate::platform::exe_file("strata")
    )
}

/// The Strata desktop app's own install folder, when `root` is one: the 0.2.29 setup installs `strata-desktop.exe` beside
/// `control\`, `harness\`, `host\` and `node\`, and it carries **no** engine package — the engine is a component the app
/// installs into its components folder (issue #124). Returns the desktop executable that made the folder recognisable.
fn desktop_install_shell(root: &Path) -> Option<PathBuf> {
    let exe = ["strata-desktop.exe", "strata-desktop"].into_iter().map(|n| root.join(n)).find(|p| p.is_file())?;
    let markers = ["control", "harness", "host", "node"].into_iter().filter(|d| root.join(d).is_dir()).count();
    (markers >= 2).then_some(exe)
}

/// The reason the desktop app's install folder is listed instead of accepted: it is the app's shell and its control server, not an
/// engine package, and the sentence says where the engine package lives.
fn desktop_install_reason(exe: &Path, ctl: Option<&Path>) -> String {
    let carries = match ctl {
        Some(c) => format!("it holds the desktop app and its own control server ({}), plus the agent harness (`harness`) and the Node runtime (`node`), not an engine package", c.display()),
        None => "it holds the desktop app (and its agent harness and Node runtime), not an engine package".to_string(),
    };
    format!("This is the Strata desktop app's own install folder ({}): {carries}. {}", exe.display(), where_engines_sentence())
}

/// Why the scan does not accept `dir`, which holds `exe`, in one sentence a person can check. It reads the folder's own
/// manifest (`engine-component.json`) or `BUILD.json` and compares it with the files beside it; nothing is run, nothing is
/// written. Layout problems and validation problems are named separately.
fn rejection_reason(dir: &Path, exe: &Path) -> String {
    let name = exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "the engine executable".into());
    let manifest = dir.join(COMPONENT_MANIFEST);
    if manifest.is_file() {
        let Some(comp) = std::fs::read(&manifest).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else {
            return "the package failed validation: its engine-component.json cannot be read as a component manifest, so nothing in this folder can be checked against it.".into();
        };
        let id = comp.get("id").and_then(Value::as_str).unwrap_or("");
        let q4_problem = detect_engine_checked(dir).err();
        let upstream_problem = detect_engine_upstream_checked(dir).err();
        let problem = if id == "strata-engine" {
            upstream_problem.or(q4_problem)
        } else {
            q4_problem.or(upstream_problem)
        };
        if let Some(p) = problem {
            let prefix = match p.kind {
                EngineProblemKind::Layout => "the package layout is not recognised: ",
                EngineProblemKind::Validation => "the package failed validation: ",
            };
            return format!("{prefix}{}", p.reason);
        }
        return "its engine-component.json does not describe the files beside it (no backend or version Plinth recognises).".into();
    }
    // No manifest at all: upstream has shipped the engine as `strata.exe` + `strata-vision.exe` + the CUDA runtime that
    // BUILD.json names, and a Qwen package without its receipt is not something to invent.
    let (gguf, reader) = (crate::platform::exe_file("strata"), crate::platform::exe_file("strata-vision"));
    let build = dir.join("BUILD.json");
    if !build.is_file() {
        return format!(
            "no engine-component.json and no BUILD.json sit beside {name}, so nothing in this folder says it is a Strata engine package. A package is unpacked as a folder of its own: BUILD.json, {gguf}, {reader}, engine-component.json and the GPU runtime libraries beside them."
        );
    }
    if !name.eq_ignore_ascii_case("strata.exe") && !name.eq_ignore_ascii_case("strata") {
        return format!("{name} is beside a BUILD.json, but the folder has no engine-component.json: that receipt is the only thing that names a Qwen engine package's files by size and SHA-256, and a start runs {gguf}, which is not here.");
    }
    let Some(b) = std::fs::read(&build).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else {
        return "its BUILD.json cannot be read, so the build it describes is unknown.".into();
    };
    if b.get("version").and_then(Value::as_str).is_none_or(str::is_empty) {
        return "its BUILD.json names no version, so the build cannot be identified.".into();
    }
    let cuda = b.get("cuda").and_then(Value::as_str).unwrap_or_default();
    let major = cuda.split('.').next().and_then(|s| s.parse::<u32>().ok());
    match major {
        Some(m @ (12 | 13)) if !cuda_runtime_beside(dir, m) => {
            return format!("its BUILD.json names CUDA {m}, but {} is not beside {name}, so the engine cannot load.", cuda_runtime_name(m));
        }
        _ => {}
    }
    if crate::vision::reader_exe(dir).is_none() {
        return format!("{reader} (the picture reader this layout carries) is not beside {name}.");
    }
    "its BUILD.json names no CUDA or HIP backend Plinth recognises, so the build's card family cannot be told.".into()
}

/// Whether a Strata server executable belongs to the legacy q4-lite package shape (only used when no manifest states the
/// logical shape). Both spellings (`.exe` and the bare Linux name) are accepted.
fn is_q4_lite_exe(server_exe: &Path) -> bool {
    server_exe
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| matches!(name.to_ascii_lowercase().as_str(), "strata-q4-lite.exe" | "strata-q4-lite"))
}

/// Logical shape of a package/build: the manifest's identity (`shape`/`id`) first, so a unified `q4_lite` package whose
/// executable is `strata.exe` is still q4-lite; only a legacy package without that identity falls back to the executable
/// name. Never guesses from a leftover executable when a manifest exists.
pub(crate) fn package_shape_of(root: &Path, exe: &Path) -> StrataPackageShape {
    let mut manifests = vec![root.join(COMPONENT_MANIFEST)];
    if let Some(parent) = exe.parent() {
        let p = parent.join(COMPONENT_MANIFEST);
        if p != manifests[0] {
            manifests.push(p);
        }
    }
    for manifest in manifests {
        let Some(comp) = std::fs::read(&manifest).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { continue };
        if let Some(shape) = StrataPackageShape::from_manifest(&comp) {
            return shape;
        }
    }
    if is_q4_lite_exe(exe) {
        StrataPackageShape::Q4Lite
    } else {
        StrataPackageShape::StrataEngine
    }
}

/// The typed refusal when two packages for the same version and backend are different Strata shapes
/// (q4-lite vs upstream strata-engine); `None` when they are the same shape. Logical identities come from the manifests
/// (not the entrypoint executable); `None` for a unified q4_lite build and an old dual-program q4_lite build is the same
/// shape as it should be. Never touches the existing build.
pub fn package_shape_conflict(
    version: &str,
    backend: &str,
    existing_root: &Path,
    existing_exe: &Path,
    candidate_root: &Path,
    candidate_exe: &Path,
) -> Option<Error> {
    let existing_q4 = package_shape_of(existing_root, existing_exe) == StrataPackageShape::Q4Lite;
    let candidate_q4 = package_shape_of(candidate_root, candidate_exe) == StrataPackageShape::Q4Lite;
    if existing_q4 == candidate_q4 {
        return None;
    }
    let shape = |q4: bool| if q4 { "q4-lite" } else { "strata-engine" };
    let existing_name = existing_exe.file_name().and_then(|n| n.to_str()).unwrap_or("strata.exe");
    let candidate_name = candidate_exe.file_name().and_then(|n| n.to_str()).unwrap_or("strata-q4-lite.exe");
    Some(Error::ImportConflict(format!(
        "Strata {version} ({backend}) is already in the library as the {} package ({}), but {} is the {} package ({}). Plinth keeps one build per version and backend and will not replace a different package type; remove the existing build first if you want to import this one. Nothing was changed.",
        shape(!candidate_q4),
        existing_name,
        candidate_root.display(),
        shape(candidate_q4),
        candidate_name
    )))
}

/// Under the same per-destination cross-process lock as an import, compare a staged Strata build with any
/// build already at its destination and either return the unchanged same-shape winner (false) or publish
/// the staged folder by rename (true). A different shape is refused with `ImportConflict` before anything
/// is moved or written; the desktop's found-build path uses this after its staging start-up test.
pub fn publish_staged_build(lib: &Library, staged: &InstalledBuild, found: &FoundBuild) -> Result<(InstalledBuild, bool)> {
    let name = staged.build.dir_name();
    let _destination = engine_build::lock_destination(lib, EngineId::Strata, &name)?;
    let dest = lib.build_dir(EngineId::Strata, &name);
    if let Some(existing) = engine_build::installed_from(&dest) {
        if let Some(err) = package_shape_conflict(&staged.build.version, staged.build.backend.as_str(), &existing.root, &existing.server_exe, &found.root, &found.server_exe) {
            return Err(err);
        }
        return Ok((existing, false));
    }
    let parent = lib.engines_dir(EngineId::Strata);
    std::fs::create_dir_all(&parent).map_err(|source| Error::Io { path: parent, source })?;
    std::fs::rename(&staged.root, &dest).map_err(|source| Error::Io { path: dest.clone(), source })?;
    let installed = engine_build::installed_from(&dest).ok_or_else(|| Error::NoBuild { engine: "Strata".into() })?;
    Ok((installed, true))
}

impl EngineAdapter for StrataAdapter {
    fn id(&self) -> EngineId {
        EngineId::Strata
    }

    fn probe_support(&self, hw: &HardwareFacts) -> Support {
        let (level, why, warnings) = GATE.check_advisory(hw);
        let mut reasons = vec![
            "Routes: the native Strata pack, or GGUF files converted by the Strata tools. The verified settings use about 14 GB of video memory and keep the rest of the model in RAM.".to_string(),
        ];
        reasons.extend(why);
        let mut s = qwen4::support(level, qwen4::scope_sentence("Strata", WHAT), reasons);
        s.warnings.splice(0..0, warnings);
        s
    }

    fn probe_model(&self, model: &ModelFiles, hw: &HardwareFacts) -> Support {
        self.probe_model_with_cause(model, hw).0
    }

    fn probe_model_with_cause(&self, model: &ModelFiles, hw: &HardwareFacts) -> (Support, Option<plinth_core::msg::Code>) {
        let base = self.probe_support(hw);
        if qwen4::is_strata_native(model.first()) {
            qwen4::native_probe(model, base)
        } else {
            let support = match qwen4::require_gguf("Strata", model) {
                Ok(()) => qwen4::gguf_support(&self.library, base, model, "Strata", qwen4::gguf_warnings("Strata", model)),
                Err(why) => Support { level: SupportLevel::Unsupported, reasons: vec![why], warnings: Vec::new() },
            };
            (support, None)
        }
    }

    fn discover_existing(&self) -> Vec<FoundBuild> {
        self.scan_all().0
    }

    fn discover_rejected(&self) -> Vec<RejectedBuild> {
        self.scan_all().1
    }

    /// The builds and the folders that are not (yet) builds, in one pass: the engines page lists both, and hashing an engine
    /// package twice per refresh would be paid by every refresh.
    fn discover_with_rejected(&self) -> (Vec<FoundBuild>, Vec<RejectedBuild>) {
        self.scan_all()
    }

    /// The scan reads the builds' receipts and never runs one: the same list, nothing executed.
    fn discover_existing_readonly(&self) -> Vec<FoundBuild> {
        self.discover_existing()
    }

    fn recommend_build(&self, hw: &HardwareFacts) -> Option<BuildRef> {
        let backend = GATE.package_for_platform(hw, crate::platform::HostPlatform::host())?;
        Some(BuildRef { engine: EngineId::Strata, version: crate::assets::strata_engine_version(backend)?.into(), backend })
    }

    fn install(&self, version: &BuildRef, sink: &dyn Progress) -> Result<InstalledBuild> {
        let platform = crate::platform::HostPlatform::host();
        if !GATE.packages.iter().any(|(b, _)| *b == version.backend) || crate::assets::strata_package_for(version.backend, platform).is_none() {
            return Err(Error::Unsupported(format!(
                "Plinth installs Strata's {} {} package only.",
                platform.word(),
                version.backend.label()
            )));
        }
        install::with_ctx_and_mirrors(&self.library, &self.downloader, &self.mirrors, sink, |ctx| install::install_strata(ctx, version.backend))
    }

    fn import(&self, found: &FoundBuild, sink: &dyn Progress) -> Result<InstalledBuild> {
        for k in ["python", "control_dir", "release_json"] {
            if !found.components.contains_key(k) {
                return Err(Error::ImportIncomplete(format!(
                    "The Strata engine folder {} was found, but not its {}. Give it with --python / --control (the Strata terminal folder with serve/server.py).",
                    found.root.display(),
                    match k {
                        "python" => "Python interpreter",
                        "control_dir" => "control server folder",
                        _ => "release.json",
                    }
                )));
            }
        }
        let exe_name = found.server_exe.file_name().and_then(|n| n.to_str()).unwrap_or("strata-q4-lite.exe").to_string();
        let required = manifest_min_runtime_of(&found.root, &found.server_exe).map_err(Error::Unsupported)?;
        if let Some(required) = &required {
            let actual = found.components.get("release_json").and_then(|p| control::control_version_from_release(p))
                .or_else(|| found.components.get("control_dir").and_then(|d| control::control_version_from_release(&d.join("BUNDLE.json"))));
            check_control_requirement(required, actual.as_deref(), &format!("Strata {} ({})", found.version, found.backend.as_str()))
                .map_err(|why| Error::Unsupported(format!("The Strata engine folder {} failed validation: {why}. Nothing was changed.", found.root.display())))?;
        }
        let candidate_q4 = package_shape_of(&found.root, &found.server_exe) == StrataPackageShape::Q4Lite;
        if candidate_q4 {
            let info = detect_engine_checked(&found.root).map_err(|p| {
                let kind = match p.kind {
                    EngineProblemKind::Layout => "unsupported package layout",
                    EngineProblemKind::Validation => "validation failed",
                };
                Error::Unsupported(format!("The Strata engine folder {} cannot be imported ({kind}): {}. Nothing was changed.", found.root.display(), p.reason))
            })?;
            if found.server_exe.file_name().and_then(|n| n.to_str()) != Some(info.exe.as_str()) || !found.server_exe.is_file() {
                return Err(Error::Unsupported(format!(
                    "The Strata engine folder {} was offered with the entrypoint {}, but its engine-component.json names {}; it was not imported.",
                    found.root.display(),
                    found.server_exe.display(),
                    info.exe
                )));
            }
        }
        let meta = BuildMeta {
            build: BuildRef { engine: EngineId::Strata, version: found.version.clone(), backend: found.backend },
            commit: found.commit.clone(),
            server_exe_rel: PathBuf::from(&exe_name),
            linked_components: if candidate_q4 {
                vec![("gguf_exe".into(), PathBuf::from(crate::platform::exe_spelling(found.components.get("gguf_exe").and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or("strata"))))]
            } else {
                Vec::new()
            },
            external_components: ["python", "control_dir", "release_json"].iter().map(|k| (k.to_string(), found.components[*k].clone())).collect(),
            library_components: vec![],
            imported_from: found.root.clone(),
        };
        // The same version and backend can be either the q4-lite package (strata-q4-lite.exe) or the upstream
        // strata-engine package (strata.exe). The comparison and the import below are one decision under the
        // destination's cross-process lock, so a concurrent caller sees either the finished winner or neither.
        let dest_name = meta.build.dir_name();
        let _destination = engine_build::lock_destination(&self.library, EngineId::Strata, &dest_name)?;
        let dest = self.library.build_dir(EngineId::Strata, &dest_name);
        if let Some(existing) = engine_build::installed_from(&dest) {
            if let Some(err) = package_shape_conflict(&found.version, found.backend.as_str(), &existing.root, &existing.server_exe, &found.root, &found.server_exe) {
                return Err(err);
            }
        }
        engine_build::import_build_in_locked_destination(&self.library, &meta, &[LinkItem { from: found.root.clone(), to: PathBuf::from(".") }], sink)
    }

    fn installed(&self) -> Vec<InstalledBuild> {
        engine_build::installed_builds(&self.library, EngineId::Strata)
    }

    fn presets(&self) -> Vec<Preset> {
        control::presets()
    }

    /// Pictures reach this engine two ways: the GGUF route through the control server's `"vision"` section and the reader beside it,
    /// the native pack through the engine itself (`--vision <Vision.strata>`, an engine whose capability record says it reads them); the plan states what a start
    /// does with them ([`vision_decision`]).
    fn supports_vision(&self) -> bool {
        true
    }

    fn plan(&self, model: &ModelFiles, opts: &LaunchOptions) -> Result<PrepPlan> {
        let route = if qwen4::is_strata_native(model.first()) { Route::Native } else { Route::Gguf };
        // extra arguments are one argv list after Plinth's own; what this engine does not take stops the plan here
        check_extra_args_for(EngineId::Strata, route == Route::Native, &opts.extra_args).map_err(Error::Unsupported)?;
        // A conversation-memory format, or a conversation-cache word, this engine does not have is refused here, in one sentence that
        // names it: `nvfp4` is PolyStrata's format, and `auto` is PolyStrata's own sizing of the conversation cache. A start that
        // fails at load, or that quietly passes a word the engine parses as 0, is worse than the sentence.
        if let Some(c) = opts.tuning.cache_type {
            c.check_for(EngineId::Strata).map_err(Error::Unsupported)?;
        }
        if route == Route::Gguf && opts.tuning.conversation_cache_mib == Some(crate::types::ConversationCache::Auto) {
            return Err(Error::Unsupported(
                "`--conversation-cache-mib auto` is PolyStrata's: its engine sizes the conversation cache from the RAM free once the model is loaded. \
                 Strata takes a number of MiB (Plinth passes 0, which keeps its conversation cache off, as the verified run did), so set a number or leave the field empty."
                    .into(),
            ));
        }
        let model_warnings = match route {
            // a native pack's companions are a coded refusal that names the file and where it was looked for (issues #75, #94)
            Route::Native => {
                qwen4::native_requirement(model)?;
                qwen4::native_warnings(model)
            }
            Route::Gguf => {
                qwen4::require_gguf("Strata", model).map_err(Error::Unsupported)?;
                qwen4::gguf_warnings("Strata", model)
            }
        };
        // The PLE source comes first: a model whose header declares the per-layer table and has none is refused here, naming the
        // file; a model without one (issue #165) needs no table and goes on to the build and the conversion.
        // A file the person chose themselves (issue #62) is validated here, before any build is picked.
        let ple = match route {
            Route::Gguf => qwen4::gguf_ple_source_with(model, opts.ple_gguf.as_deref())?,
            Route::Native => Some(qwen4::native_ple(model)),
        };
        let (build, other_build) = self.pick_build_for(route, model, opts)?;
        verify_build_requirement(&build)?;
        PyEnv::from_build(&build)?;
        let mut steps = Vec::new();
        let mut warnings: Vec<String> = model_warnings;
        if route == Route::Gguf {
            warnings.extend(qwen4::content_warnings(&self.library, "Strata", model));
        }
        // the one pairing of this plan: the sentence below and the launch are built from it, and it is pinned in the plan's
        // options so that a second resolution cannot pick another file. A native pack has no projector to pair: its picture file
        // is the pack's own companion and needs no reader program.
        let pairing = match route {
            Route::Gguf => crate::vision::resolve(model.first(), opts.mmproj.as_ref()),
            Route::Native => native_pairing(opts.mmproj.as_ref()),
        };
        warnings.extend(pairing.warnings.iter().cloned());
        warnings.extend(other_build);
        // a tuning field this route's engine has no option for is said, never silently dropped
        if let Some(w) = opts.tuning.ignored_warning(EngineId::Strata, route == Route::Native) {
            warnings.push(w);
        }
        // The extra arguments are appended last and are the effective ones: a person's own `--mmap-experts` there is the one that
        // runs, so a saved "off" is contradicted by their own switch. Said in the plan instead of quietly splitting the answer
        // (the command line already carries one copy of their switch, `gguf_args`).
        if route == Route::Gguf
            && opts.tuning.mmap_experts == Some(false)
            && opts.extra_args.iter().any(|a| a == "--mmap-experts" || a.starts_with("--mmap-experts="))
        {
            warnings.push(
                "Your own --mmap-experts in the extra arguments is the one that runs: the extra arguments come last, so the experts are mapped even though the expert switch is off. Set the switch to on, or remove the flag, to make the setting and the command line one answer."
                    .to_string(),
            );
        }
        let mut extra = 0u64;
        let mut derived_plan = None;
        match route {
            Route::Native => {
                steps.push("Use the Strata pack and the PLE table where they are stored; nothing is copied or moved.".to_string());
                let inputs = Self::tokenizer_inputs_for(&build, Some(model))?;
                let (_, st) = derived::lookup(&self.library, EngineId::Strata, TOKENIZER_KIND, &inputs)?;
                if st.usable() {
                    steps.push("The tokenizer is already converted (stamped copy in the library).".into());
                } else {
                    // a conversion like the GGUF route's: planned as derived files, so it asks for approval, is held to the write cap
                    // and shows its size as an estimate
                    let d = convert::plan(&self.library, &self.native_tokenizer_job(&build, model)?)?;
                    steps.push("Convert the four tokenizer files with Strata's own converter (small: the estimate below is an upper bound, about 13 MB for the verified pack). Plinth makes it once, into the library, and never writes next to your model files.".into());
                    steps.extend(d.conversion_steps.iter().map(|s| format!("Conversion step: {s}")));
                    extra = d.needs_bytes;
                    derived_plan = Some(d);
                }
            }
            Route::Gguf => {
                steps.push("Use the GGUF files where they are stored; nothing is copied or moved.".to_string());
                match &ple {
                    Some(ple) => steps.push(format!("Give Strata {} as its PLE table (--ple-gguf): it holds {}.", ple.display(), qwen4::PLE_TENSOR)),
                    // no per-layer table in this model at all: Plinth passes none and lets the engine answer (issue #165)
                    None => steps.push(format!(
                        "Strata is given the model without a per-layer token table: this file's header ({}) declares no {}, so there is no table to read. Plinth starts it anyway and shows the engine's own error if it cannot run this model.",
                        model.facts.architecture.as_deref().unwrap_or("no architecture"),
                        qwen4::PLE_TENSOR
                    )),
                }
                // A lookup error is a real read/build error, not a cache state: keep it instead of
                // replacing it with the architecture sentence. A valid stamped conversion may still
                // be reused; only a new conversion is refused for a known wrong architecture.
                let (dir, st) = self.gguf_status_for(&build, model)?;
                if !st.usable() {
                    if let Some(arch) = incompatible_gguf_architecture(model) {
                        return Err(incompatible_gguf_architecture_error(arch));
                    }
                }
                if st.usable() {
                    steps.push(format!("Use the converted trunk, pack and expert profile in {} (stamp checked).", dir.display()));
                } else {
                    let d = convert::plan(&self.library, &self.gguf_job(&build, model)?)?;
                    steps.push("The converted trunk40.gguf, pack and expert profile are needed (about 25 GB, built by the Strata tools in about an hour). Plinth makes them once, into the library, and never writes next to your model files.".to_string());
                    steps.extend(d.conversion_steps.iter().enumerate().map(|(i, s)| format!("Conversion step {} of {}: {s}", i + 1, d.conversion_steps.len())));
                    extra = d.needs_bytes;
                    derived_plan = Some(d);
                }
            }
        }
        steps.push(format!("Start Strata engine {} through its control server.", build.build.version));
        // what this start does with the model's pictures: the GGUF route reads them through `strata-vision.exe` (the run config's
        // "vision" section, on the CPU unless the parameters chose the card), the native route's engine reads the pack's picture file
        // itself unless disabled or known not to work
        let vision = vision_decision(&self.library, &build, model, &pairing);
        steps.push(vision.sentence_with(opts.tuning.vision_gpu.unwrap_or(false)));
        if route == Route::Gguf && vision.is_on() && qwen4::gguf_family_model_name(model).is_none() {
            warnings.push("The model name is unfamiliar. Plinth will pass the projector, but an older control server may drop --vision.".into());
        }
        // the plan's projector becomes an explicit choice: the prepare and the launch use the very file this plan showed, and a
        // file that disappeared in between is a refusal, not a silent start without pictures. What the decision turned down (the
        // person's own off, or a control that will not keep the pictures for this file) is pinned as "no pictures": the plan's
        // sentence said text only, so the prepare must not refuse the start it described, and a run config that names no file has
        // nothing for the control server to fail on.
        let mut plan_options = opts.clone();
        if route == Route::Gguf {
            plan_options.mmproj = Some(match vision.projector() {
                Some(file) => MmprojChoice::File(file.to_path_buf()),
                None => MmprojChoice::Off,
            });
        }
        // the files the plan was made for: the GGUF files by their digests, and for a native pack its pack, its PLE table and its
        // four tokenizer files by content, so that both routes are held to what the user approved
        let input_identity = Some(match route {
            Route::Gguf => qwen4::input_identity_with_ple(&self.library, model, opts.ple_gguf.as_deref())?,
            Route::Native => qwen4::native_input_identity(&self.library, model)?,
        });
        Ok(PrepPlan { engine: EngineId::Strata, model: model.clone(), options: plan_options, build, steps, extra_disk_bytes: extra, warnings, derived: derived_plan, write_cap: None, input_identity, native_pack: None })
    }

    fn resolve_inputs(&self, plan: PrepPlan, sink: &dyn Progress) -> Result<PrepPlan> {
        // both routes: a native pack reads its pack and PLE table once (until Plinth holds a digest for that version of them) and
        // its tokenizer files on every plan, so the plan that is carried out names the files by their content
        qwen4::resolve_plan(&self.library, plan, |m, o| self.plan(m, o), sink)
    }

    fn prepare(&self, plan: &PrepPlan, sink: &dyn Progress) -> Result<Prepared> {
        let route = if qwen4::is_strata_native(plan.model.first()) { Route::Native } else { Route::Gguf };
        // the PLE source first, so a chosen file that was replaced since the plan is refused before anything is read or converted;
        // a model that has no table needs none (issue #165), so `None` is a normal answer here
        if route == Route::Gguf {
            let _ = qwen4::gguf_ple_source_with(&plan.model, plan.options.ple_gguf.as_deref())?;
        }
        // the files must be the ones the plan was approved for (a native pack by its pack, its PLE table and its tokenizer files),
        // before anything is looked up, reused, read or converted
        match route {
            Route::Gguf => qwen4::check_approved_inputs(&self.library, plan)?,
            Route::Native => qwen4::check_identity(plan, || qwen4::native_input_identity(&self.library, &plan.model))?,
        }
        // only a conversion that is not there yet runs; everything else is looked up by `prepared_readonly`
        let missing = match route {
            Route::Native => {
                let inputs = Self::tokenizer_inputs_for(&plan.build, Some(&plan.model))?;
                matches!(derived::lookup(&self.library, EngineId::Strata, TOKENIZER_KIND, &inputs)?.1, Status::Missing)
            }
            Route::Gguf => {
                let (_, st) = self.gguf_status_for(&plan.build, &plan.model)?;
                if let Some(arch) = incompatible_gguf_architecture(&plan.model) {
                    // A fresh stamped conversion (including one adopted for this model) is reused. A stale
                    // or missing cache is not a conversion to reuse, so the known incompatibility is
                    // reported instead of letting the old cache hide what a new conversion would refuse.
                    // Lookup/read errors propagate above and are never swallowed.
                    if !st.usable() {
                        return Err(incompatible_gguf_architecture_error(arch));
                    }
                }
                matches!(st, Status::Missing)
            }
        };
        if missing {
            let job = match route {
                Route::Native => self.native_tokenizer_job(&plan.build, &plan.model)?,
                Route::Gguf => self.gguf_job(&plan.build, &plan.model)?,
            };
            // the same executor as every other conversion: the approved write cap, the free-space reserve and the disk budget
            convert::run_capped(&self.library, &job, sink, plan.write_cap)?;
        }
        self.prepared_readonly(plan)
    }

    fn prepared_readonly(&self, plan: &PrepPlan) -> Result<Prepared> {
        verify_build_requirement(&plan.build)?;
        let route = if qwen4::is_strata_native(plan.model.first()) { Route::Native } else { Route::Gguf };
        let mut artifacts = std::collections::BTreeMap::new();
        // the PLE source first, so a chosen file that is no longer usable is refused before anything is read; a model with no table
        // of its own gets no `ple` artifact at all, and the launch passes no `--ple-gguf` (issue #165)
        let ple = match route {
            Route::Gguf => qwen4::gguf_ple_source_with(&plan.model, plan.options.ple_gguf.as_deref())?,
            Route::Native => Some(qwen4::native_ple(&plan.model)),
        };
        // the files must be the ones the plan was approved for, before anything is looked up or read
        match route {
            Route::Gguf => qwen4::check_approved_inputs(&self.library, plan)?,
            Route::Native => qwen4::check_identity(plan, || qwen4::native_input_identity(&self.library, &plan.model))?,
        }
        if let Some(ple) = ple {
            artifacts.insert("ple".to_string(), ple);
        }
        let fingerprint = match route {
            Route::Native => {
                let inputs = Self::tokenizer_inputs_for(&plan.build, Some(&plan.model))?;
                let fp = inputs.fingerprint().map_err(|e| Error::Unsupported(e.to_string()))?;
                let (dir, st) = derived::lookup(&self.library, EngineId::Strata, TOKENIZER_KIND, &inputs)?;
                match st {
                    Status::Fresh { .. } => {}
                    Status::Missing => {
                        return Err(Error::Unsupported(format!(
                            "The converted tokenizer is not in {} yet; it has to be made once (`plinth engine prepare`) before a start can use it. Nothing was converted.",
                            dir.display()
                        )))
                    }
                    Status::Stale { changes } => {
                        return Err(Error::Unsupported(format!(
                            "The converted tokenizer in {} no longer matches its inputs ({}); it will not be used.",
                            dir.display(),
                            changes.iter().map(|c| c.to_string()).collect::<Vec<_>>().join("; ")
                        )))
                    }
                }
                artifacts.insert("tokenizer".to_string(), dir.join("tokenizer"));
                fp
            }
            Route::Gguf => {
                let (dir, st) = self.gguf_status_for(&plan.build, &plan.model)?;
                match st {
                    Status::Fresh { fingerprint } => {
                        artifacts.insert("trunk".to_string(), dir.join("trunk40.gguf"));
                        artifacts.insert("pack".to_string(), dir.join("pack"));
                        artifacts.insert("tokenizer".to_string(), dir.join("pack").join("tokenizer"));
                        artifacts.insert("profile".to_string(), dir.join("expert-profile.bin"));
                        fingerprint
                    }
                    Status::Missing => {
                        return Err(Error::Unsupported(format!(
                            "The converted Strata trunk, pack and expert profile are not in {} yet; they have to be made once (`plinth engine prepare`) before a start can use them. Nothing was converted.",
                            dir.display()
                        )))
                    }
                    Status::Stale { changes } => {
                        return Err(Error::Unsupported(format!(
                            "The converted Strata files in {} no longer match their inputs ({}); they will not be used.",
                            dir.display(),
                            changes.iter().map(|c| c.to_string()).collect::<Vec<_>>().join("; ")
                        )))
                    }
                }
            }
        };
        // pictures: the plan pinned the projector it showed (an explicit file, or "off"), or, on the native route, the pack's own
        // picture file. If that file cannot be used now, or the reader is gone, the start is refused instead of quietly running text
        // only (see `control::check_vision_at_prepare`); whether a run config's section would end the start is the engine's answer
        // (`caps_shim::vision_section_fatal`), never a comparison here.
        let pairing = match qwen4::is_strata_native(plan.model.first()) {
            true => native_pairing(plan.options.mmproj.as_ref()),
            false => crate::vision::resolve(plan.model.first(), plan.options.mmproj.as_ref()),
        };
        let decision = vision_decision(&self.library, &plan.build, &plan.model, &pairing);
        let pinned = match &plan.options.mmproj {
            Some(MmprojChoice::File(p)) if !qwen4::is_strata_native(plan.model.first()) => Some(p.as_path()),
            _ => None,
        };
        control::check_vision_at_prepare(pinned, caps_shim::vision_section_fatal(&plan.build.build), &decision, &mut artifacts)?;
        // a start that reads pictures on the native route also shows the control server the engine it starts, and names the pack the way the
        // control reads it: without both the control removes `--vision` (see `caps_shim::native_pack`)
        if artifacts.contains_key(control::VISION_PACK) {
            let pack = caps_shim::native_pack(&self.library, &plan.build, plan.model.first());
            artifacts.insert(control::CONTROL_COMPONENTS.to_string(), components::ensure_view(&self.library, &plan.build)?);
            if let Some(name) = pack.family_model_name {
                artifacts.insert(control::CONTROL_FAMILY_NAME.to_string(), PathBuf::from(name));
            }
        }
        let port = free_port().map_err(|e| Error::Io { path: PathBuf::from("127.0.0.1"), source: e })?;
        Ok(Prepared { engine: EngineId::Strata, model: plan.model.clone(), options: plan.options.clone(), build: plan.build.clone(), port, fingerprint, artifacts })
    }

    fn launch_spec(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts) -> LaunchSpec {
        self.spec_of(prepared, preset, hw, true)
    }

    /// A preview decides the same command line from the hardware alone: it does not run the engine's `--help` to read which
    /// multi-GPU flags this build documents, so it decides from what a start already wrote down and `probes` says what a real start
    /// would ask when nothing is known yet.
    fn launch_spec_preview(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts) -> LaunchPreview {
        let devices = device_plan(&prepared.build, &prepared.options, hw, qwen4::is_strata_native(prepared.model.first()), false);
        let mut probes = Vec::new();
        // only a decision this preview could not make is worth naming: when the build's answer is known (a start or a fit wrote it
        // down), the preview's line is the start's line
        if matches!(devices.supported, crate::gpuplan::Supported::Unknown) {
            let requested = prepared.options.tuning.devices.clone().unwrap_or(crate::hardware::Devices::Auto);
            let cards = hw.launch_gpus(&requested, prepared.build.build.backend.gpu_vendor(), prepared.options.force_cpu, true).0;
            if cards.is_multi() {
                let exe = if qwen4::is_strata_native(prepared.model.first()) { prepared.build.server_exe.clone() } else { gguf_exe(prepared) };
                probes.push(format!(
                    "a real start runs `{} --help` (a fraction of a second) to read which graphics-card flags this build documents, then names the cards, the context and the estimate from that answer; this preview runs nothing and shows the one-card launch it can decide without asking, which is the launch of a build whose help documents no spread",
                    exe.display()
                ));
            }
        }
        // the split flag is not in this build's `--help`, so a real start asks the build itself whether it takes `--layer-split auto`
        // (the owner's two-card GGUF start needs it). A preview runs no program: until a start has written that answer down, its line
        // is the one-card launch
        if !qwen4::is_strata_native(prepared.model.first()) && matches!(devices.supported, crate::gpuplan::Supported::ListSelectsOne { .. }) {
            let exe = gguf_exe(prepared);
            if crate::multigpu::known_split_in(&prepared.build.root, &exe).is_none() {
                probes.push(format!(
                    "a real start runs `{} --serve --layer-split bogus` (a fraction of a second, no model and no server) to learn whether this build takes `--layer-split auto`, which its `--help` never prints; when it does, the model is spread over every card of the set and the context and the estimate are the cards'; this preview runs nothing and shows the one-card launch it can decide without asking",
                    exe.display()
                ));
            }
        }
        LaunchPreview { plan: devices, spec: self.spec_of(prepared, preset, hw, false), probes }
    }

    fn launch_notes(&self, prepared: &Prepared, hw: &HardwareFacts) -> Vec<String> {
        let mut notes = Vec::new();
        // The cards this start tells the engine about, the same decision the command line uses. No program is run here: a note is
        // written on a preview too (`plinth run --dry-run`), so it uses what a start already read from the build's `--help`, and a
        // preview's note says what a real start would decide.
        let plan = device_plan(&prepared.build, &prepared.options, hw, qwen4::is_strata_native(prepared.model.first()), false);
        notes.extend(plan.notes.iter().cloned());
        notes.extend(self.vision_notes(prepared));
        notes
    }

    fn gpu_plan(&self, build: &InstalledBuild, model: &ModelFiles, hw: &HardwareFacts, opts: &LaunchOptions) -> crate::gpuplan::GpuPlan {
        device_plan(build, opts, hw, qwen4::is_strata_native(model.first()), true)
    }
}

impl StrataAdapter {
    /// The installed builds for a plan or launch. An unrecoverable journal is an error when its build is selected, never
    /// a start on half-written records; damage elsewhere does not block a healthy explicit choice or active default.
    fn installed_for_launch(&self, selected: Option<&BuildRef>) -> Result<Vec<InstalledBuild>> {
        engine_build::installed_builds_checked(&self.library, EngineId::Strata, selected)
    }

    /// [`EngineAdapter::launch_spec`] with the graphics cards decided (`ask_help`: whether this start may run the engine's own
    /// `--help`; a preview may not).
    fn spec_of(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts, ask_help: bool) -> LaunchSpec {
        let env = PyEnv::from_build(&prepared.build).expect("checked in plan");
        let t = control::EngineTuning::for_engine(EngineId::Strata, &prepared.options, hw);
        let alias = prepared.options.alias.clone().unwrap_or_else(|| prepared.model.name.clone());
        let engine_dir = prepared.build.bin_dir.clone();
        let native = qwen4::is_strata_native(prepared.model.first());
        // the cards first, so the context is sized from the effective set's free video memory (never the request's sum)
        let device = device_plan(&prepared.build, &prepared.options, hw, native, ask_help);
        let ctx = control::engine_context_on(preset.id, &prepared.options, &prepared.model, hw, &t, prepared.build.build.backend.gpu_vendor(), Some(&device));
        let device_args = device.args.as_slice();
        // the pack's picture file the prepare pinned, and only while it is still a file: one removed in between is said in the launch
        // notes rather than named on a command line the engine cannot open
        let vision_file = match native {
            true => prepared.artifacts.get(control::VISION_PACK).filter(|p| p.is_file()).cloned(),
            false => None,
        };
        let cfg = if native {
            // the native route always has its table: the pack's second file, or the one next to it
            let ple = prepared.artifacts.get("ple").cloned().unwrap_or_else(|| qwen4::native_ple(&prepared.model));
            ControlConfig {
                backend: control::control_backend(prepared.build.build.backend),
                exe: prepared.build.server_exe.clone(),
                args: native_args(&prepared.model.shards[0], &ple, ctx, device_args, &t, vision_file.as_deref(), &prepared.options.extra_args),
                tokenizer: prepared.artifacts["tokenizer"].clone(),
                model_name: alias.clone(),
                // with pictures on, the control reads the pack by its own build name (the alias goes in `aliases`) and sees the engine
                family_model_name: vision_file.as_ref().and(prepared.artifacts.get(control::CONTROL_FAMILY_NAME)).map(|n| n.to_string_lossy().into_owned()),
                components_dir: vision_file.as_ref().and(prepared.artifacts.get(control::CONTROL_COMPONENTS)).cloned(),
                vision: None,
                // the native route names its one card with `--device`, as it always has
                gpu: Vec::new(),
                layer_split: None,
                arch: "qwen4exp_q4_lite",
                lib_dirs: vec![engine_dir],
                log_name: "strata.log",
                mtp_flag: false,
                drafting: Drafting::Off,
                thinking_off: control::thinking_off_by_default(),
            }
        } else {
            let gguf_exe = gguf_exe(prepared);
            // the control server's own two keys, exactly as the owner's run config carries them (`"gpu": [0,1]`,
            // `"layer_split": "auto"`): only for a launch that really spreads, so a control that reads them sets the same
            // CUDA_VISIBLE_DEVICES and appends the same `--layer-split auto` the arguments already name
            let split_cards: Vec<usize> = match device.supported {
                crate::gpuplan::Supported::ListAndSplit { .. } if device.effective.is_multi() => hw.vendor_indices(&device.effective),
                _ => Vec::new(),
            };
            let layer_split = (!split_cards.is_empty()).then_some("auto");
            // the reader's `model` is the trunk the engine reads as its text model, as Strata's setup writes it; the section itself is
            // dropped when either of its files is gone (see `VisionSection::of_prepared`). The device and the image limit are the
            // person's two parameters choices, with Plinth's old values (CPU, 300) when nothing is set (issue #377)
            let section = control::VisionSection::of_prepared_with(prepared, prepared.artifacts["trunk"].clone(), t.vision_gpu, t.vision_max_tokens);
            // the bare switch, and only where the engine takes it as one (caps_shim::bare_vision_last)
            let vision_flag = section.is_some() && caps_shim::bare_vision_last(&prepared.build.build);
            ControlConfig {
                backend: control::control_backend(prepared.build.build.backend),
                exe: gguf_exe,
                args: gguf_args(&prepared.artifacts["pack"], &prepared.artifacts["trunk"], ple_of(prepared).as_deref(), &prepared.artifacts["profile"], ctx, device_args, &t, vision_flag, &gguf_extra(&prepared.options)),
                tokenizer: prepared.artifacts["tokenizer"].clone(),
                model_name: alias.clone(),
                family_model_name: section.as_ref().and(qwen4::gguf_family_model_name(&prepared.model)).map(String::from),
                components_dir: None,
                vision: section,
                gpu: split_cards,
                layer_split,
                arch: "qwen4exp_q4_lite",
                lib_dirs: vec![engine_dir],
                log_name: "strata.log",
                mtp_flag: true,
                drafting: Drafting::Off,
                thinking_off: control::thinking_off_by_default(),
            }
        };
        let mut spec = control::control_spec(EngineId::Strata, &env, &cfg, prepared.port, alias);
        // the cards the plan bound (`CUDA_VISIBLE_DEVICES`, `CUDA_DEVICE_ORDER`): the engine is inherited from this process, so the
        // set the plan sized its context from is exactly the set the engine sees
        spec.env.extend(device.env.iter().cloned());
        spec
    }

    /// What this start does with the model's pictures (the vision half of [`EngineAdapter::launch_notes`]).
    fn vision_notes(&self, prepared: &Prepared) -> Vec<String> {
        if let Some(pack) = prepared.artifacts.get(control::VISION_PACK) {
            return if pack.is_file() {
                vec![format!(
                    "Images requested: Plinth asks engine {} to read the pack's picture file {} directly (--vision <file>). No separate reader is needed.",
                    prepared.build.build.version,
                    pack.display()
                )]
            } else {
                vec![format!(
                    "Images are off for this start: the pack's picture file {} was removed between the plan and the launch, so the engine is started without it. Put it back beside the pack to read pictures again.",
                    pack.display()
                )]
            };
        }
        if !prepared.artifacts.contains_key(control::VISION_PROJECTOR) {
            return Vec::new();
        }
        match vision_files(prepared) {
            Some((projector, reader)) => {
                let reader = reader.file_name().and_then(|n| n.to_str()).unwrap_or("the picture reader");
                // where the reader runs is the person's choice, and its memory is the reader's own either way (issue #377): the
                // model's figures do not change, and a GPU reader asks the card for its own video memory when it starts
                if prepared.options.tuning.vision_gpu.unwrap_or(false) {
                    vec![format!(
                        "Images are on: {reader} reads the vision projector {} on the card, so it uses its own video memory (not counted in the model's figures); the control server falls back to the CPU reader by itself if it cannot start.",
                        projector.display()
                    )]
                } else {
                    vec![format!(
                        "Images are on: {reader} reads the vision projector {} on the CPU, so it takes no video memory; the first picture of a conversation takes a moment longer than a text-only turn.",
                        projector.display()
                    )]
                }
            }
            None => vec!["Images are off for this start: the vision projector or the picture reader was removed between the plan and the launch, and a run config that names a file Strata cannot open ends the whole start. Load it again to run with pictures.".into()],
        }
    }
}

/// The program the GGUF route runs: the recorded `gguf_exe` component, else `strata` beside the recorded exe. An upstream
/// `strata-engine` build has no q4-lite exe, so `strata` is both the recorded server exe and the GGUF-route engine (issue #61); the
/// component is preferred when present so an imported q4-lite build keeps its recorded shape.
fn gguf_exe(prepared: &Prepared) -> PathBuf {
    gguf_exe_of(&prepared.build)
}

/// [`gguf_exe`] from a build alone (a fit question, which has no `Prepared` yet).
fn gguf_exe_of(build: &InstalledBuild) -> PathBuf {
    build.components.get("gguf_exe").cloned().unwrap_or_else(|| {
        let named = build.bin_dir.join(crate::platform::exe_file("strata"));
        if named.is_file() {
            named
        } else {
            build.server_exe.clone()
        }
    })
}

/// What this launch tells the engine about the graphics cards, and the sentences that explain it (see [`crate::gpuplan`]).
///
/// The flags come from the engine's own `--help` ([`crate::multigpu`]), never from a guess. The real `strata.exe` `0.1.77`
/// documents `--gpu LIST` — "run on these GPUs, comma-separated nvidia-smi/PCI indices (default: every visible one)" — but nothing
/// that spreads the model, and a real launch with `--gpu 0,1` ran on **card 0 alone**: its log named GPU 0, card 1 stayed at its
/// baseline, and the many-card context it had been sized for (560128) could not exist on the one card that loaded. So a `--gpu` list
/// **selects** cards, it does not prove a split: this route names one card and sizes every figure from it. Only a build that also
/// documents `--layer-split auto` gets a spread, and the Go route's documented split pair gets its own flags. The GGUF engine of
/// 0.1.77 is the exception a help cannot show: it **takes** `--layer-split auto` although it never prints the flag, so a real start
/// asks the build itself (the split probe below), and a build that answers yes is spread over the cards of the request, bound with
/// `CUDA_VISIBLE_DEVICES`. The native route's `--device` names one card. A build that could not be asked, or whose help does not say
/// how several cards are given, is started on one card with a note that says so; a build that documents no device flag at all is left
/// to pick its own cards, and the figure is then **unknown**, never the request's sum. Nothing here refuses a start. `ask` is `false`
/// for a preview, which runs no program of the engine and reads what a start already wrote down.
fn device_plan(build: &InstalledBuild, options: &LaunchOptions, hw: &HardwareFacts, native: bool, ask: bool) -> crate::gpuplan::GpuPlan {
    use crate::gpuplan::{GpuPlan, Supported};
    use crate::hardware::{Devices, GpuSet};
    use crate::multigpu::{self, DeviceArgs, Help, Policy, Route, ValueForm};
    let route = if native { Route::StrataNative } else { Route::StrataGguf };
    let requested = options.tuning.devices.clone().unwrap_or(Devices::Auto);
    let (cards, cpu_ignored) = hw.launch_gpus(&requested, build.build.backend.gpu_vendor(), options.force_cpu, true);
    let numbers: Vec<String> = hw.vendor_indices(&cards).iter().map(usize::to_string).collect();
    let weights: Vec<u64> = cards.indices.iter().filter_map(|i| hw.gpus.get(*i)).map(|g| g.vram_total_mib).collect();
    let exe = if native { build.server_exe.clone() } else { gguf_exe_of(build) };
    // a real start asks the build; a preview (and a note written for a preview) uses only what a start already read
    let help = if ask { multigpu::read_help_in(&build.root, &exe) } else { multigpu::known_help_in(&build.root, &exe) };
    let answered = help.as_ref();
    let help_arg = if ask { Help::Asked(answered) } else { answered.map_or(Help::NotRun, |h| Help::Asked(Some(h))) };
    let policy = multigpu::policy(route, help_arg);
    // Strata's GGUF engine takes `--layer-split auto` although its `--help` never prints the flag (0.1.77; evidence in
    // `docs/evidence/strata-0.1.77-layer-split.md` of the strata-multigpu worktree): a real `--gpu 0,1` launch loaded on card 0 alone,
    // while the same build with `--layer-split auto` prints `layer split across 2 GPUs: CUDA0, then CUDA1 (split auto)`. The build
    // itself is asked, once per build, with the smallest argument set that reaches the split parser and loads no model.
    let split = match (&policy, native) {
        (Policy::ListSelectsOne { .. }, false) => {
            if ask {
                multigpu::read_split_in(&build.root, &exe)
            } else {
                multigpu::known_split_in(&build.root, &exe)
            }
        }
        _ => None,
    };
    let flag_of = |flag: &str| -> Option<ValueForm> {
        let h = answered?;
        match flag {
            "--device" => h.device,
            "--gpu" => h.gpu,
            "--split-device" => h.split_device,
            "--tensor-split" => h.tensor_split,
            _ => None,
        }
    };
    let supported = Supported::of(&policy, policy.flag().and_then(flag_of));
    let best = hw.best_card(&cards, build.build.backend.gpu_vendor(), build.build.backend.gpu_vendor());
    let one = best.map_or(GpuSet::default(), |c| GpuSet { indices: vec![c] });
    let one_number = hw.vendor_indices(&one).first().copied().unwrap_or(0).to_string();
    let user = multigpu::user_device_args(&options.extra_args);
    if cards.is_empty() {
        return GpuPlan::cpu(requested, supported).with_user_args(hw, &user);
    }
    // The binding of a **subset** to the cards it names belongs to the build's own runtime: a CUDA engine reads
    // `CUDA_VISIBLE_DEVICES`, a HIP engine `HIP_VISIBLE_DEVICES`, a SYCL engine `ZE_AFFINITY_MASK` (see `GpuPlan::visibility`).
    // The numbers are the vendor ordinals the plan and the engine's own flags use, never the probe's indices when another
    // vendor's card sits between them.
    let visibility = |set: &GpuSet| GpuPlan::visibility(build.build.backend, &hw.vendor_indices(set));
    let mut plan = match &policy {
        // a list flag: every card of the request is named in it, in the form the help shows
        Policy::DeviceList { flag, enable } => {
            let form = flag_of(flag).unwrap_or(ValueForm::Comma);
            GpuPlan::cards(requested.clone(), supported.clone(), cards.clone(), DeviceArgs::list(flag, enable, &numbers, form).args)
        }
        Policy::RepeatedDevice { flag } => {
            GpuPlan::cards(requested.clone(), supported.clone(), cards.clone(), DeviceArgs::list(flag, &[], &numbers, ValueForm::Repeated).args)
        }
        Policy::OneDevice { flag } => GpuPlan::one_of(requested.clone(), supported.clone(), best.unwrap_or(0), DeviceArgs::one(flag, &one_number).args),
        // the help names a list of cards and no spread, but the build itself accepts `--layer-split auto`: the chosen cards
        // are bound with the runtime's visibility variable, the split spreads the model over exactly them, and every figure
        // (context, offload, estimate) is theirs. This is the owner's own two-card start (`"gpu": [0,1]`,
        // `"layer_split": "auto"`, and no `--gpu` in the arguments). The list flag is not written here: the binding makes the
        // chosen cards the engine's 0..N-1, so passing the original ordinals again would name devices it cannot see.
        Policy::ListSelectsOne { flag } if split == Some(true) => {
            let form = flag_of(flag).unwrap_or(ValueForm::Comma);
            let listable = numbers.len() == cards.len();
            if cards.is_multi() && listable {
                GpuPlan::cards(requested.clone(), Supported::ListAndSplit { flag, form }, cards.clone(), vec!["--layer-split".to_string(), "auto".to_string()])
                    .with_env(visibility(&cards))
            } else if cards.is_multi() {
                // the chosen cards cannot all be named to this build: one card, and a note that says why, rather than a spread of
                // cards Plinth cannot confirm the engine sees
                GpuPlan::one_of(requested.clone(), Supported::ListAndSplit { flag, form }, best.unwrap_or(0), DeviceArgs::one(flag, &one_number).args).with_note(format!(
                    "This build takes `--layer-split auto`, and you asked for {} cards, but Plinth cannot name every one of them to it, so this \
                     launch starts on {} and cards {} stay idle; nothing is refused.",
                    cards.len(),
                    one.names(hw).join(" + "),
                    cards.without(best.unwrap_or(0)).names(hw).join(", ")
                ))
            } else {
                // one card: there is nothing to spread, and the engine's own flag names the card whose figures were read
                GpuPlan::one_of(requested.clone(), Supported::ListAndSplit { flag, form }, best.unwrap_or(0), DeviceArgs::one(flag, &one_number).args)
            }
        }
        // a list of cards and nothing that spreads the model over them: the list selects the cards the engine may see, and the model
        // stays on one. The real Strata 0.1.77 ran on card 0 alone with `--gpu 0,1` (its log named GPU 0, card 1 idle), so this
        // launch names one card, and every figure (the context, the offload, the estimate) is that card's. When the build was asked
        // and said it does not take `--layer-split`, the note says that too: the probe was run, and this is its answer.
        Policy::ListSelectsOne { flag } => {
            let idle = cards.without(best.unwrap_or(0)).names(hw);
            let idle = match idle.len() {
                0 => String::new(),
                1 => format!("; {} stays idle", idle[0]),
                _ => format!("; {} stay idle", idle.join(", ")),
            };
            GpuPlan::one_of(requested.clone(), supported.clone(), best.unwrap_or(0), DeviceArgs::one(flag, &one_number).args).with_note(format!(
                "This build's `--help` documents a list in `{}`, but nothing that spreads the model over the cards it names: a real \
                 launch of Strata 0.1.77 with `--gpu 0,1` loaded on card 0 alone (its log named GPU 0, and card 1 stayed idle), so a \
                 large context sized for the pair could not be held. This launch names one card ({}) and sizes the context and the \
                 estimate from it{}.{}",
                flag,
                one.names(hw).join(" + "),
                idle,
                match split {
                    Some(false) => " The build itself was asked about `--layer-split` and answered that it does not take it, so there is nothing more to pass.",
                    None if ask => " Plinth also asked the build whether it takes `--layer-split`, and its answer was neither a yes nor a no.",
                    _ => "",
                }
            ))
        }
        // the Strata routes document no blind spread (PolyStrata's `--layer-split auto` is its own): one card, said plainly
        Policy::SpreadsAll { .. } => GpuPlan::one_of(requested.clone(), supported.clone(), best.unwrap_or(0), DeviceArgs::one(if native { "--device" } else { "--gpu" }, &one_number).args)
            .with_note(format!("This build documents only a spread over every card it sees, which cannot be limited to a chosen set, so this launch starts on {} and the others stay idle; nothing is refused.", one.names(hw).join(" + "))),
        Policy::TensorSplit => {
            let mut args = vec!["--layer-split".to_string(), "auto".to_string()];
            let w: Vec<String> = if weights.len() == numbers.len() && weights.iter().all(|v| *v > 0) { weights.iter().map(u64::to_string).collect() } else { numbers.iter().map(|_| "1".to_string()).collect() };
            args.extend(DeviceArgs::list("--tensor-split", &[], &w, flag_of("--tensor-split").unwrap_or(ValueForm::Comma)).args);
            GpuPlan::cards(requested.clone(), supported.clone(), cards.clone(), args)
        }
        Policy::Unclear { why } => GpuPlan::one_of(requested.clone(), supported.clone(), best.unwrap_or(0), DeviceArgs::one("--device", &one_number).args)
            .with_note(format!("This build's `--help` names more than one device but not how they are given ({why}), so this launch uses {} and cards {} stay idle; nothing is refused. Choose one card in Parameters, or name the cards yourself in the extra arguments.", one.names(hw).join(" + "), cards.without(best.unwrap_or(0)).names(hw).join(", "))),
        Policy::ChoosesItself => GpuPlan::engine_chooses(requested.clone(), supported.clone(), format!("its `--help` documents no flag that names the cards, so {} picks them itself", exe.file_name().and_then(|n| n.to_str()).unwrap_or("the engine")), one.clone(), vec![])
            .with_note("Nothing is refused: the engine picks its own cards, and the video memory is marked unknown rather than summed over the cards you asked for. Name the cards in the extra arguments if this build has a flag its help does not show."),
        Policy::Unknown if ask => GpuPlan::one_of(requested.clone(), supported.clone(), best.unwrap_or(0), DeviceArgs::one(if native { "--device" } else { "--gpu" }, &one_number).args)
            .with_note(format!("Plinth could not ask this build which graphics-card flags it takes (its `--help` did not answer), so it is started on card {} and cards {} stay idle; nothing is refused. Add the flags this build documents to the extra arguments to use them.", one_number, cards.without(best.unwrap_or(0)).names(hw).join(", "))),
        Policy::Unknown => GpuPlan::one_of(requested.clone(), supported.clone(), best.unwrap_or(0), DeviceArgs::one(if native { "--device" } else { "--gpu" }, &one_number).args)
            .with_note(format!("A real start reads this build's own `--help` and names the cards it documents; this preview runs nothing, so the line shows the one-card form ({}). Cards {} are not left out by choice.", one.names(hw).join(" + "), cards.without(best.unwrap_or(0)).names(hw).join(", "))),
    };
    if plan.effective.is_multi()
        && matches!(plan.supported, Supported::DeviceList { .. } | Supported::RepeatedDevice { .. } | Supported::TensorSplit | Supported::ListAndSplit { .. })
    {
        let n = plan.effective.len();
        let names = plan.effective.names(hw).join(" + ");
        let why = match &plan.supported {
            Supported::TensorSplit => "in proportion to their video memory (the `--layer-split auto --tensor-split` this build documents)",
            Supported::ListAndSplit { .. } => {
                "with `--layer-split auto`: the build accepts it although its `--help` never prints it (Plinth asked the build), and the \
                 chosen cards are bound with the runtime's own visibility variable (CUDA_VISIBLE_DEVICES, HIP_VISIBLE_DEVICES or \
                 ZE_AFFINITY_MASK, according to the build) so the engine sees exactly them"
            }
            _ => "by the flag this build's `--help` documents",
        };
        plan = plan.with_note(format!("The model is spread over {n} cards ({names}), {why}."));
    }
    plan = plan.explain_single(hw, &cards);
    if cpu_ignored {
        plan = plan.with_note("The Strata engines run on a graphics card only, so a CPU-only choice is not applied: this launch uses every card that suits this build.");
    }
    let chosen = options.tuning.devices.as_ref().is_some_and(|d| d.chosen().is_some());
    if chosen && !cards.is_empty() && plan.notes.is_empty() {
        plan = plan.with_note(format!("You chose {}, so this launch uses {} and nothing else.", cards.names(hw).join(" + "), if cards.len() == 1 { "it" } else { "them" }));
    }
    plan.with_user_args(hw, &user)
}

/// The file passed as `--ple-gguf`, when this start has one: what `prepare` resolved (`artifacts["ple"]`), else resolved again
/// from the model files and the launch's chosen file (issue #62). `None` for a model whose header declares no per-layer token table
/// (issue #165): nothing is passed, and the engine reports for itself. It is never an index into the parts: a model has exactly the
/// parts it has.
fn ple_of(prepared: &Prepared) -> Option<PathBuf> {
    prepared.artifacts.get("ple").cloned().or_else(|| {
        if qwen4::is_strata_native(prepared.model.first()) {
            Some(qwen4::native_ple(&prepared.model))
        } else {
            qwen4::gguf_ple_source_with(&prepared.model, prepared.options.ple_gguf.as_deref()).ok().flatten()
        }
    })
}

/// Native pack model from the path of the `.strata` file.
pub fn native_model(pack: &Path) -> Result<ModelFiles> {
    qwen4::native_model(pack)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `--device <n>` arguments of the native route, as [`device_plan`] hands them to [`native_args`].
    fn device(n: usize) -> Vec<String> {
        vec!["--device".to_string(), n.to_string()]
    }

    /// The `--gpu <n>` arguments of the GGUF route for one card.
    fn gpu(n: usize) -> Vec<String> {
        vec!["--gpu".to_string(), n.to_string()]
    }

    /// The values the verified run passed, as a person could set them (and as the audit's "old values" name them).
    fn verified() -> control::EngineTuning {
        control::EngineTuning {
            kv: Some("int8"),
            kv_bytes: control::kv_word_bytes("int8"),
            threads: 8,
            vram_reserve_mib: Some(1536),
            vram_reserve_from_extra: false,
            reserve_floor_mib: 0,
            conversation_cache: Some(ConversationCache::Mib(0)),
            ram_keep_gib: Some(8),
            pool_workers: 0,
            prefill: Some(256),
            mmap_experts: true,
            vision_gpu: false,
            vision_max_tokens: 300,
        }
    }

    #[test]
    fn the_control_server_is_told_the_build_s_own_backend_word() {
        // The control server picks its device binding (CUDA/HIP/ZE) and its backend-only rules from `"backend"`; every package
        // Plinth offers for Strata must write its own word rather than the CUDA default.
        assert_eq!(control::control_backend(Backend::Cuda13), "cuda");
        assert_eq!(control::control_backend(Backend::Cuda12), "cuda");
        for hip in [Backend::HipRdna2, Backend::HipRdna3, Backend::HipRdna4] {
            assert_eq!(control::control_backend(hip), "hip", "{hip:?}");
        }
        assert_eq!(control::control_backend(Backend::Sycl), "sycl");
        assert_eq!(control::control_backend(Backend::Cpu), "cuda", "no CPU build is offered: the control's own default");
    }

    #[test]
    fn a_hip_or_sycl_build_writes_its_own_backend_into_the_run_config() {
        // The whole path, not only the word helper: `spec_of` must put the build's backend into the file the control server reads.
        // The control uses it to set HIP_VISIBLE_DEVICES / ZE_AFFINITY_MASK instead of the CUDA variables and for its backend-only
        // engine rules. A native pack is enough; it names one card either way.
        use std::collections::BTreeMap;

        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let engine = t.path().join("engine");
        std::fs::create_dir_all(&engine).unwrap();
        let python = t.path().join("python.exe");
        std::fs::write(&python, b"py").unwrap();
        let control = t.path().join("control");
        std::fs::create_dir_all(control.join("serve")).unwrap();
        std::fs::create_dir_all(control.join("tools")).unwrap();
        std::fs::write(control.join("serve").join("server.py"), b"# control").unwrap();
        std::fs::write(control.join("tools").join("strata_tokenizer.py"), b"# tokenizer").unwrap();
        let tokenizer = t.path().join("tokenizer");
        std::fs::create_dir_all(&tokenizer).unwrap();
        let m = native_pack_set(&t.path().join("model"));
        let a = StrataAdapter::new(lib);
        let preset = a.presets().remove(0);
        for (backend, word) in [(Backend::Cuda13, "cuda"), (Backend::HipRdna2, "hip"), (Backend::HipRdna4, "hip"), (Backend::Sycl, "sycl")] {
            let server = engine.join("strata-q4-lite.exe");
            std::fs::write(&server, b"exe").unwrap();
            let mut components = BTreeMap::new();
            components.insert("python".to_string(), python.clone());
            components.insert("control_dir".to_string(), control.clone());
            let build = InstalledBuild {
                build: BuildRef { engine: EngineId::Strata, version: "0.1.76".into(), backend },
                root: engine.clone(),
                bin_dir: engine.clone(),
                server_exe: server,
                mode: InstallMode::Downloaded,
                commit: None,
                components,
            };
            let mut artifacts = BTreeMap::new();
            artifacts.insert("tokenizer".to_string(), tokenizer.clone());
            let prepared = Prepared { engine: EngineId::Strata, model: m.clone(), options: LaunchOptions::default(), build, port: 4242, fingerprint: String::new(), artifacts };
            let cfg = run_config(&a.spec_of(&prepared, &preset, &HardwareFacts::default(), false));
            assert_eq!(cfg["backend"], word, "{backend:?}: {cfg}");
        }
    }

    /// The whole path for a HIP GGUF subset start: the run config the control reads and the environment Plinth hands that
    /// control must agree. `backend` is `hip`, the run config's `gpu` names the chosen vendor ordinals, and the control's
    /// environment carries `HIP_VISIBLE_DEVICES` for the same pair (and no CUDA variable). This is the check the two halves
    /// (JSON word and plan binding) are easy to let drift apart on.
    #[test]
    fn a_hip_gguf_subset_start_writes_the_hip_word_and_the_same_hip_visibility_to_the_control() {
        use std::collections::BTreeMap;
        let t = tempfile::tempdir().unwrap();
        let mut b = sample_build(t.path(), Backend::HipRdna3, "strata.exe");
        let python = t.path().join("python.exe");
        std::fs::write(&python, b"py").unwrap();
        let control = t.path().join("control");
        std::fs::create_dir_all(control.join("serve")).unwrap();
        std::fs::create_dir_all(control.join("tools")).unwrap();
        std::fs::write(control.join("serve/server.py"), b"# control").unwrap();
        std::fs::write(control.join("tools/strata_tokenizer.py"), b"# tokenizer").unwrap();
        b.components.insert("python".into(), python);
        b.components.insert("control_dir".into(), control);
        let hw = three_amd_cards();
        gguf_help_of_0_1_77(&b.server_exe);
        crate::multigpu::remember_split(&b.server_exe, true);
        let pack = t.path().join("pack");
        std::fs::create_dir_all(&pack).unwrap();
        let trunk = t.path().join("trunk40.gguf");
        std::fs::write(&trunk, b"trunk").unwrap();
        let profile = t.path().join("profile.bin");
        std::fs::write(&profile, b"profile").unwrap();
        let tokenizer = t.path().join("tokenizer");
        std::fs::create_dir_all(&tokenizer).unwrap();
        let mut artifacts = BTreeMap::new();
        artifacts.insert("pack".to_string(), pack);
        artifacts.insert("trunk".to_string(), trunk);
        artifacts.insert("profile".to_string(), profile);
        artifacts.insert("tokenizer".to_string(), tokenizer);
        let opts = LaunchOptions { tuning: Tuning { devices: Some(crate::hardware::Devices::Cards(vec![1, 2])), ..Default::default() }, ..Default::default() };
        let prepared = Prepared { engine: EngineId::Strata, model: qwen4_set(&t.path().join("model"), "UD-Q4_K_XL"), options: opts, build: b, port: 4242, fingerprint: String::new(), artifacts };
        let a = StrataAdapter::new(Library::new(t.path().join("lib")));
        let preset = a.presets().remove(0);
        let spec = a.spec_of(&prepared, &preset, &hw, false);
        let cfg = run_config(&spec);
        assert_eq!(cfg["backend"], "hip", "{cfg}");
        assert_eq!(cfg["gpu"], serde_json::json!([1, 2]), "the run config names the same vendor ordinals as the binding: {cfg}");
        assert_eq!(spec.env.get("HIP_VISIBLE_DEVICES").map(String::as_str), Some("1,2"), "the control child sees the chosen pair: {:?}", spec.env);
        assert!(!spec.env.contains_key("CUDA_VISIBLE_DEVICES"), "a HIP start does not carry a CUDA binding: {:?}", spec.env);
    }

    #[test]
    fn native_arguments_are_the_verified_ones() {
        let a = native_args(Path::new("p.strata"), Path::new("ple.gguf"), 1536, &device(0), &verified(), None, &[]);
        assert_eq!(&a[..6], ["--model", "p.strata", "--ple-gguf", "ple.gguf", "--max-ctx", "1536"]);
        assert!(a.join(" ").ends_with("--device 0 --kv int8 --vram-reserve 1536"));
    }

    #[test]
    fn the_reserve_and_the_cache_type_follow_the_setting() {
        let mut t = verified();
        t.vram_reserve_mib = Some(512);
        t.kv = Some("q4_0");
        let a = native_args(Path::new("p.strata"), Path::new("ple.gguf"), 1536, &device(0), &t, None, &[]).join(" ");
        assert!(a.ends_with("--kv q4_0 --vram-reserve 512"), "{a}");
    }

    #[test]
    fn extra_arguments_travel_with_the_engine_args_and_never_after_the_bare_vision() {
        let extra = ["--seed".to_string(), "7".to_string()];
        // native route: after Plinth's own arguments, verbatim
        let n = native_args(Path::new("p.strata"), Path::new("ple.gguf"), 1536, &device(0), &verified(), None, &extra);
        assert_eq!(&n[n.len() - 2..], ["--seed", "7"], "{}", n.join(" "));
        // GGUF route with pictures: the bare `--vision` stays last (the control server's walker eats what follows it)
        let g = gguf_args(Path::new("pk"), Path::new("t.gguf"), Some(Path::new("s2.gguf")), Path::new("prof.bin"), 1024, &gpu(0), &verified(), true, &extra);
        assert_eq!(g.last().map(String::as_str), Some("--vision"), "{}", g.join(" "));
        assert_eq!(&g[g.len() - 3..g.len() - 1], ["--seed", "7"], "{}", g.join(" "));
    }

    #[test]
    fn one_chosen_card_is_named_by_both_launch_paths() {
        use crate::hardware::{Devices, GpuFacts, GpuVendor};
        let card = |name: &str, vendor, mib| GpuFacts { name: name.into(), vendor, vram_total_mib: mib, vram_free_mib: Some(mib), compute_capability: None, driver_version: None, uuid: None };
        let hw = HardwareFacts { gpus: vec![card("small", GpuVendor::Nvidia, 8192), card("big", GpuVendor::Nvidia, 24576)], ram_total_bytes: 32 << 30, ram_free_bytes: None };
        // a person names the second card: both routes are told that number, not "0"
        let mut opts = LaunchOptions::default();
        opts.tuning.devices = Some(Devices::Cards(vec![1]));
        let cards = hw.launch_gpus(&Devices::Cards(vec![1]), Some(GpuVendor::Nvidia), false, true).0;
        let numbers = hw.vendor_indices(&cards);
        assert_eq!(numbers, [1]);
        let n = native_args(Path::new("p.strata"), Path::new("ple.gguf"), 1536, &device(1), &verified(), None, &[]).join(" ");
        assert!(n.contains("--device 1 "), "{n}");
        let g = gguf_args(Path::new("pk"), Path::new("t.gguf"), Some(Path::new("s2.gguf")), Path::new("prof.bin"), 1024, &gpu(1), &verified(), false, &[]).join(" ");
        assert!(g.contains("--gpu 1 "), "{g}");
        // the default is every card, and the estimate's figures are the set's total
        let all = hw.launch_gpus(&Devices::Auto, Some(GpuVendor::Nvidia), false, true).0;
        assert_eq!(all.indices, [0, 1]);
        assert_eq!(all.total_mib(&hw), 8192 + 24576);
        assert_eq!(all.names(&hw), ["small", "big"]);
    }

    /// A build record whose server executable is a real (empty) file, so a test can remember a `--help` answer for it.
    fn sample_build(dir: &Path, backend: Backend, exe: &str) -> InstalledBuild {
        let server = dir.join(exe);
        std::fs::write(&server, b"strata").unwrap();
        InstalledBuild {
            build: BuildRef { engine: EngineId::Strata, version: "0.1.56".into(), backend },
            root: dir.to_path_buf(),
            bin_dir: dir.to_path_buf(),
            server_exe: server,
            mode: InstallMode::Hardlinked,
            commit: None,
            components: Default::default(),
        }
    }

    /// Two NVIDIA cards of two architectures, listed in the probe's order (the smaller, older one first).
    fn two_card_pc() -> HardwareFacts {
        use crate::hardware::{GpuFacts, GpuVendor};
        let card = |name: &str, mib: u64, free: u64, cc| GpuFacts { name: name.into(), vendor: GpuVendor::Nvidia, vram_total_mib: mib, vram_free_mib: Some(free), compute_capability: Some(cc), driver_version: None, uuid: None };
        HardwareFacts { gpus: vec![card("RTX 4060", 8192, 7000, (8, 9)), card("RTX 5080", 16303, 15000, (12, 0))], ram_total_bytes: 32 << 30, ram_free_bytes: Some(20 << 30) }
    }

    /// Three NVIDIA cards of one architecture, in the probe's order.
    fn three_flat_cards() -> HardwareFacts {
        use crate::hardware::{GpuFacts, GpuVendor};
        let card = |name: &str, mib: u64, free: u64| GpuFacts { name: name.into(), vendor: GpuVendor::Nvidia, vram_total_mib: mib, vram_free_mib: Some(free), compute_capability: Some((8, 9)), driver_version: None, uuid: None };
        HardwareFacts {
            gpus: vec![card("card A", 8192, 7000), card("card B", 12288, 11000), card("card C", 16303, 15000)],
            ram_total_bytes: 64 << 30,
            ram_free_bytes: Some(48 << 30),
        }
    }

    /// Three AMD cards of one architecture, in the probe's order: the HIP build's own vendor ordinals are 0,1,2.
    fn three_amd_cards() -> HardwareFacts {
        use crate::hardware::{GpuFacts, GpuVendor};
        let card = |name: &str, mib: u64, free: u64| GpuFacts { name: name.into(), vendor: GpuVendor::Amd, vram_total_mib: mib, vram_free_mib: Some(free), compute_capability: Some((11, 0)), driver_version: None, uuid: None };
        HardwareFacts {
            gpus: vec![card("RX 7600", 8192, 7000), card("RX 7800 XT", 16384, 15000), card("RX 7900 XTX", 24576, 22000)],
            ram_total_bytes: 64 << 30,
            ram_free_bytes: Some(48 << 30),
        }
    }

    /// Two Intel Arc cards: the SYCL build's Level Zero ordinals are 0 and 1.
    fn two_intel_cards() -> HardwareFacts {
        use crate::hardware::{GpuFacts, GpuVendor};
        let card = |name: &str, mib: u64, free: u64| GpuFacts { name: name.into(), vendor: GpuVendor::Intel, vram_total_mib: mib, vram_free_mib: Some(free), compute_capability: None, driver_version: None, uuid: None };
        HardwareFacts { gpus: vec![card("Arc A770", 16384, 15000), card("Arc B580", 12288, 11000)], ram_total_bytes: 32 << 30, ram_free_bytes: Some(20 << 30) }
    }

    /// The GGUF route's real `--help` (`strata.exe` 0.1.77): `--gpu LIST` and no `--layer-split` on a line of its own.
    fn gguf_help_of_0_1_77(exe: &Path) {
        crate::multigpu::remember_help(
            exe,
            crate::multigpu::parse_help(
                "  --gpu LIST           run on these GPUs, comma-separated nvidia-smi/PCI indices (default: every
                       visible one); sets CUDA_VISIBLE_DEVICES/CUDA_DEVICE_ORDER inside the engine,
  --trim-stage-weights an explicit --layer-split: each GPU loads only its own layers' dense weights
",
            ),
        );
    }

    /// The dual-GPU acceptance's other half: the same 0.1.77 build **takes** `--layer-split auto` although its `--help` never prints
    /// it (the build's own answer to `--serve --layer-split bogus`, written down by a start). Then a two-card Strata GGUF start names
    /// both cards, passes the split, binds the pair with `CUDA_VISIBLE_DEVICES`, and sizes the context and the estimate from the pair —
    /// exactly the owner's own two-card start (`"gpu": [0, 1]`, `"layer_split": "auto"`, K=39).
    #[test]
    fn a_strata_gguf_build_that_takes_the_undocumented_layer_split_spreads_over_the_cards_it_was_given() {
        use crate::hardware::{Devices, GpuVendor};
        let t = tempfile::tempdir().unwrap();
        let b = sample_build(t.path(), Backend::Cuda12, "strata.exe");
        let hw = two_card_pc();
        gguf_help_of_0_1_77(&b.server_exe);
        // until the build was asked, the help alone cannot promise a split: one card
        let before = device_plan(&b, &LaunchOptions::default(), &hw, false, false);
        assert_eq!(before.effective.indices, [1], "{before:?}");
        // the build itself answered that it takes the flag (`layer split across 2 GPUs` / the grammar line)
        crate::multigpu::remember_split(&b.server_exe, true);
        let plan = device_plan(&b, &LaunchOptions::default(), &hw, false, false);
        assert_eq!(plan.supported.as_str(), "list_and_split", "{plan:?}");
        assert_eq!(plan.effective.indices, [0, 1], "both cards are the effective set: {plan:?}");
        assert_eq!(plan.args, ["--layer-split", "auto"], "the binding names the cards; the list flag is not written beside it: {plan:?}");
        assert_eq!(
            plan.env,
            [("CUDA_DEVICE_ORDER".to_string(), "PCI_BUS_ID".to_string()), ("CUDA_VISIBLE_DEVICES".to_string(), "0,1".to_string())],
            "the engine is bound to exactly the cards the figures were read from: {plan:?}"
        );
        assert_eq!(plan.memory(&hw), crate::gpuplan::GpuMemory::Known { total_mib: 8_192 + 16_303, free_mib: Some(7_000 + 15_000) });
        assert_eq!(plan.estimate_set(&hw).indices, [0, 1], "the estimate is the pair's, never one card's: {plan:?}");
        assert!(plan.notes.iter().any(|n| n.contains("--layer-split auto") && n.contains("CUDA_VISIBLE_DEVICES")), "{:?}", plan.notes);
        // the command line the plan hands the engine carries the split, while the cards are the visibility binding's: an
        // `--gpu 0,1` on its own can never be the launch again
        let j = gguf_args(Path::new("pk"), Path::new("t.gguf"), Some(Path::new("s2.gguf")), Path::new("prof.bin"), 1024, &plan.args, &verified(), false, &[]).join(" ");
        assert!(j.contains("--layer-split auto --kv"), "{j}");
        assert!(!j.contains("--gpu 0,1"), "the visibility binding names the pair, not a second list: {j}");
        // a preview and a start read the same written-down answers and decide the same two-card launch
        let launch = device_plan(&b, &LaunchOptions::default(), &hw, false, true);
        let preview = device_plan(&b, &LaunchOptions::default(), &hw, false, false);
        assert_eq!(launch.args, plan.args, "{launch:?}");
        assert_eq!(launch.env, plan.env, "the preview shows the device binding: {launch:?}");
        assert_eq!(preview.args, launch.args);
        // the pair's free memory sizes a context no single card could hold (the acceptance's 560128 on one card was the bug)
        let model = ModelFiles {
            name: "m".into(),
            shards: vec![PathBuf::from("m.gguf")],
            total_bytes: 15_000 << 20,
            facts: crate::gguf::GgufFacts {
                architecture: Some("qwen4exp".into()),
                block_count: Some(8),
                context_length: Some(600_000),
                head_count: Some(8),
                head_count_kv: Some(2),
                key_length: Some(64),
                ..Default::default()
            },
            companions: vec![],
        };
        let tuning = control::EngineTuning::for_engine(EngineId::Strata, &LaunchOptions::default(), &hw);
        let one = crate::gpuplan::GpuPlan::one_of(Devices::Auto, crate::gpuplan::Supported::OneDevice { flag: "--gpu" }, 1, vec![]);
        let ctx_one = control::engine_context_on(crate::types::PresetId::Balanced, &LaunchOptions::default(), &model, &hw, &tuning, Some(GpuVendor::Nvidia), Some(&one));
        let ctx_pair = control::engine_context_on(crate::types::PresetId::Balanced, &LaunchOptions::default(), &model, &hw, &tuning, Some(GpuVendor::Nvidia), Some(&plan));
        assert_eq!(ctx_one, control::VERIFIED_CONTEXT, "one card's free memory holds only the verified floor: {ctx_one}");
        assert!(ctx_pair > 100_000, "the pair's free memory is what the two-card context is sized from: {ctx_pair}");
    }

    /// A build that answered **no**: the same one-card launch as #148, with a note that names the build's own answer rather than only
    /// its help.
    #[test]
    fn a_strata_gguf_build_that_answers_no_split_stays_on_one_card_and_says_so() {
        let t = tempfile::tempdir().unwrap();
        let b = sample_build(t.path(), Backend::Cuda12, "strata.exe");
        let hw = two_card_pc();
        gguf_help_of_0_1_77(&b.server_exe);
        crate::multigpu::remember_split(&b.server_exe, false);
        let plan = device_plan(&b, &LaunchOptions::default(), &hw, false, false);
        assert_eq!(plan.supported.as_str(), "list_selects_one", "{plan:?}");
        assert_eq!(plan.args, ["--gpu", "1"], "{plan:?}");
        assert_eq!(plan.effective.indices, [1]);
        assert!(plan.env.is_empty(), "one card needs no binding: {plan:?}");
        assert!(plan.notes.iter().any(|n| n.contains("does not take it")), "the note carries the build's own answer: {:?}", plan.notes);
    }

    /// Two of three cards chosen on a build that takes the split: the pair is bound through the runtime's visibility variable,
    /// and the third card is in neither the arguments nor the figure. The original ordinals are not passed again beside the
    /// binding: after `CUDA_VISIBLE_DEVICES=0,2` the engine sees two devices numbered 0 and 1, so `--gpu 0,2` would name a
    /// device it cannot see.
    #[test]
    fn a_split_over_a_strict_subset_of_three_cards_binds_and_sizes_only_the_chosen_pair() {
        use crate::hardware::Devices;
        let t = tempfile::tempdir().unwrap();
        let b = sample_build(t.path(), Backend::Cuda12, "strata.exe");
        let hw = three_flat_cards();
        gguf_help_of_0_1_77(&b.server_exe);
        crate::multigpu::remember_split(&b.server_exe, true);
        let opts = LaunchOptions { tuning: Tuning { devices: Some(Devices::Cards(vec![0, 2])), ..Default::default() }, ..Default::default() };
        let plan = device_plan(&b, &opts, &hw, false, false);
        assert_eq!(plan.effective.indices, [0, 2], "{plan:?}");
        assert_eq!(plan.args, ["--layer-split", "auto"], "{plan:?}");
        assert_eq!(plan.env, [("CUDA_DEVICE_ORDER".to_string(), "PCI_BUS_ID".to_string()), ("CUDA_VISIBLE_DEVICES".to_string(), "0,2".to_string())], "the third card is invisible to the engine: {plan:?}");
        assert!(!plan.args.iter().any(|a| a == "1" || a.contains(",1")), "the card that was not chosen is in no argument: {plan:?}");
        assert_eq!(plan.memory(&hw), crate::gpuplan::GpuMemory::Known { total_mib: 8_192 + 16_303, free_mib: Some(7_000 + 15_000) });
    }

    /// A HIP Strata GGUF build is an AMD engine: its subset binding belongs on `HIP_VISIBLE_DEVICES`, never on the CUDA
    /// variable, and after the binding the engine sees the chosen cards as 0..N-1, so the original ordinals are not passed
    /// again in `--gpu`. A non-zero single card is still named by the engine's own flag and needs no binding.
    #[test]
    fn a_hip_gguf_build_binds_hip_visible_devices_and_keeps_single_card_selection_on_its_own_flag() {
        use crate::hardware::Devices;
        let t = tempfile::tempdir().unwrap();
        let b = sample_build(t.path(), Backend::HipRdna3, "strata.exe");
        let hw = three_amd_cards();
        gguf_help_of_0_1_77(&b.server_exe);
        crate::multigpu::remember_split(&b.server_exe, true);
        // default: every AMD card, bound through the HIP runtime's own variable
        let plan = device_plan(&b, &LaunchOptions::default(), &hw, false, false);
        assert_eq!(plan.args, ["--layer-split", "auto"], "{plan:?}");
        assert_eq!(plan.env, [("HIP_VISIBLE_DEVICES".to_string(), "0,1,2".to_string())], "{plan:?}");
        assert!(!plan.env.iter().any(|(k, _)| k == "CUDA_VISIBLE_DEVICES"), "an AMD build is not bound by the CUDA variable: {plan:?}");
        assert_eq!(plan.effective.indices, [0, 1, 2]);
        // one chosen card, not card 0: the engine's own flag names the vendor ordinal; no visibility binding is needed
        let one = LaunchOptions { tuning: Tuning { devices: Some(Devices::Cards(vec![2])), ..Default::default() }, ..Default::default() };
        let plan = device_plan(&b, &one, &hw, false, false);
        assert_eq!(plan.args, ["--gpu", "2"], "{plan:?}");
        assert!(plan.env.is_empty(), "one card needs no binding: {plan:?}");
        assert_eq!(plan.effective.indices, [2]);
        // a strict subset: the pair is bound as HIP ordinals; after the binding the engine numbers them 0,1, so `--gpu 1,2`
        // (the original ordinals) would name a device it cannot see and must not be written beside the binding
        let pair = LaunchOptions { tuning: Tuning { devices: Some(Devices::Cards(vec![1, 2])), ..Default::default() }, ..Default::default() };
        let plan = device_plan(&b, &pair, &hw, false, false);
        assert_eq!(plan.args, ["--layer-split", "auto"], "{plan:?}");
        assert_eq!(plan.env, [("HIP_VISIBLE_DEVICES".to_string(), "1,2".to_string())], "{plan:?}");
        assert_eq!(plan.effective.indices, [1, 2]);
        assert!(!plan.args.iter().any(|a| a == "1,2" || a == "2"), "no second, remapped list: {plan:?}");
    }

    /// A SYCL Strata GGUF build is a Level Zero/SYCL engine: its cards are bound with `ZE_AFFINITY_MASK` (and the
    /// level-zero selector), never with the CUDA or HIP variables. The same subset rule as HIP applies.
    #[test]
    fn a_sycl_gguf_build_binds_ze_affinity_mask_and_never_the_cuda_or_hip_variables() {
        let t = tempfile::tempdir().unwrap();
        let b = sample_build(t.path(), Backend::Sycl, "strata.exe");
        let hw = two_intel_cards();
        gguf_help_of_0_1_77(&b.server_exe);
        crate::multigpu::remember_split(&b.server_exe, true);
        let plan = device_plan(&b, &LaunchOptions::default(), &hw, false, false);
        assert_eq!(plan.args, ["--layer-split", "auto"], "{plan:?}");
        assert_eq!(
            plan.env,
            [("ZE_AFFINITY_MASK".to_string(), "0,1".to_string()), ("ONEAPI_DEVICE_SELECTOR".to_string(), "level_zero:gpu".to_string())],
            "{plan:?}"
        );
        assert!(!plan.env.iter().any(|(k, _)| k == "CUDA_VISIBLE_DEVICES" || k == "HIP_VISIBLE_DEVICES"), "{plan:?}");
        assert_eq!(plan.effective.indices, [0, 1]);
    }

    /// The dual-GPU acceptance evidence for a build that answers no (or could not be asked), as a test: Strata `0.1.77` documents
    /// `--gpu LIST` and nothing that spreads the model, and a real launch with `--gpu 0,1` loaded on **card 0 alone** (its log named
    /// GPU 0, card 1 stayed at its baseline, and the 560128 token context sized for the pair could not exist on the one card that
    /// loaded). A list selects cards; it is not a split. So the plan names one card, and its video memory — and therefore the context —
    /// is that card's, never the pair's.
    #[test]
    fn a_strata_gguf_gpu_list_that_documents_no_split_names_one_card_and_sizes_from_it() {
        use crate::hardware::{Devices, GpuVendor};
        let t = tempfile::tempdir().unwrap();
        let b = sample_build(t.path(), Backend::Cuda12, "strata.exe");
        let hw = two_card_pc();
        // the real Strata 0.1.77 GGUF help: one comma list of nvidia-smi/PCI indices in --gpu, and no --layer-split/--split-device
        crate::multigpu::remember_help(&b.server_exe, crate::multigpu::parse_help("  --gpu LIST           run on these GPUs, comma-separated nvidia-smi/PCI indices (default: every
                       visible one); sets CUDA_VISIBLE_DEVICES/CUDA_DEVICE_ORDER inside the engine,
  --trim-stage-weights an explicit --layer-split: each GPU loads only its own layers' dense weights
"));
        let plan = device_plan(&b, &LaunchOptions::default(), &hw, false, false);
        // the plan names one card: the best of the set (the newer, roomier one here; two equal cards keep the probe's first)
        assert_eq!(plan.args, ["--gpu", "1"], "{plan:?}");
        assert_eq!(plan.effective.indices, [1], "{plan:?}");
        assert_eq!(plan.supported.as_str(), "list_selects_one", "{plan:?}");
        assert!(!plan.supported.clone().names_several(), "a list that cannot spread is not a multi-card support: {plan:?}");
        assert_eq!(plan.memory(&hw), crate::gpuplan::GpuMemory::Known { total_mib: 16_303, free_mib: Some(15_000) });
        assert_eq!(plan.estimate_set(&hw).indices, [1], "the estimate is that card's, never the pair's");
        assert!(plan.notes.iter().any(|n| n.contains("0.1.77") && n.contains("card 0 alone")), "{:?}", plan.notes);
        // the command line the plan hands the engine carries that one card
        let j = gguf_args(Path::new("pk"), Path::new("t.gguf"), Some(Path::new("s2.gguf")), Path::new("prof.bin"), 1024, &plan.args, &verified(), false, &[]).join(" ");
        assert!(j.contains("--gpu 1 ") && !j.contains("--gpu 1,0"), "{j}");
        // a pair chosen by hand is still one card: the best of the chosen pair, and nothing from the third card of the PC
        let chosen = LaunchOptions { tuning: Tuning { devices: Some(Devices::Cards(vec![0, 1])), ..Default::default() }, ..Default::default() };
        let plan = device_plan(&b, &chosen, &hw, false, false);
        assert_eq!(plan.args, ["--gpu", "1"], "{plan:?}");
        assert_eq!(plan.effective.indices, [1]);
        // the context is the one card's: the pair's spare video memory would have sized a very much longer one
        let model = ModelFiles {
            name: "m".into(),
            shards: vec![PathBuf::from("m.gguf")],
            total_bytes: 15_000 << 20,
            facts: crate::gguf::GgufFacts {
                architecture: Some("qwen4exp".into()),
                block_count: Some(8),
                context_length: Some(600_000),
                head_count: Some(8),
                head_count_kv: Some(2),
                key_length: Some(64),
                ..Default::default()
            },
            companions: vec![],
        };
        let tuning = control::EngineTuning::for_engine(EngineId::Strata, &LaunchOptions::default(), &hw);
        let ctx_one = control::engine_context_on(crate::types::PresetId::Balanced, &LaunchOptions::default(), &model, &hw, &tuning, Some(GpuVendor::Nvidia), Some(&plan));
        let pair = crate::gpuplan::GpuPlan::cards(
            Devices::Auto,
            crate::gpuplan::Supported::DeviceList { flag: "--gpu", form: crate::multigpu::ValueForm::Comma },
            hw.select_gpus(&Devices::Auto, Some(GpuVendor::Nvidia)),
            vec!["--gpu".into(), "0,1".into()],
        );
        let ctx_pair = control::engine_context_on(crate::types::PresetId::Balanced, &LaunchOptions::default(), &model, &hw, &tuning, Some(GpuVendor::Nvidia), Some(&pair));
        assert_eq!(ctx_one, control::VERIFIED_CONTEXT, "one card's free memory holds only the verified floor");
        assert!(ctx_pair > 500_000, "the pair's total free memory is what the old plan sized: {ctx_pair}");
        // a preview and a start of the same build read the same written-down `--help` and decide the same one-card launch
        let launch = device_plan(&b, &chosen, &hw, false, true);
        let preview = device_plan(&b, &chosen, &hw, false, false);
        assert_eq!(launch.args, preview.args, "the preview shows the arguments a start would pass: {launch:?}");
    }

    #[test]
    fn a_go_route_help_gets_the_split_pair_and_the_native_route_takes_one_card_of_a_two_card_pc() {
        use crate::hardware::{Devices, GpuSet};
        let t = tempfile::tempdir().unwrap();
        let b = sample_build(t.path(), Backend::Cuda12, "strata.exe");
        let hw = two_card_pc();
        // the Go route's own shape: --gpu int, and --layer-split auto with --split-device 0,1
        crate::multigpu::remember_help(
            &b.server_exe,
            crate::multigpu::parse_help("      --gpu int                 CUDA device index to run on (default 0)
      --layer-split string      how the layers are split over the devices: none, layer, row or auto (default \"layer\")
      --split-device string     device ids to spread the layers over, for example 0,1 or 1,0,2
"),
        );
        let plan = device_plan(&b, &LaunchOptions::default(), &hw, false, false);
        assert_eq!(plan.args, ["--layer-split", "auto", "--split-device", "0,1"], "{plan:?}");
        assert_eq!(plan.effective.indices, [0, 1]);
        // the native route takes one card (its `--device` names one number): the **best** card, not the first probed
        let native = sample_build(t.path(), Backend::Cuda12, "strata-q4-lite.exe");
        crate::multigpu::remember_help(&native.server_exe, crate::multigpu::parse_help("  --device N              the graphics card to use (default: 0)
"));
        let plan = device_plan(&native, &LaunchOptions::default(), &hw, true, false);
        assert_eq!(plan.effective.indices, [1], "the newer, roomier card: {plan:?}");
        assert_eq!(plan.args, ["--device", "1"], "{plan:?}");
        assert!(plan.notes.iter().any(|n| n.contains("one")), "{:?}", plan.notes);
        // and the estimate's basis is that one card, never the pair's sum
        assert_eq!(plan.memory(&hw), crate::gpuplan::GpuMemory::Known { total_mib: 16_303, free_mib: Some(15_000) });
        assert_eq!(plan.estimate_set(&hw), GpuSet { indices: vec![1] });
        // a CPU choice is not applied by these engines, and the plan says so
        let cpu = LaunchOptions { tuning: Tuning { devices: Some(Devices::Cpu), ..Default::default() }, ..Default::default() };
        let plan = device_plan(&native, &cpu, &hw, true, false);
        assert!(!plan.effective.is_empty() && plan.notes.iter().any(|n| n.contains("CPU-only choice is not applied")), "{plan:?}");
    }

    /// Three cards, two chosen: a list flag with no documented split still selects one card, while a documented tensor split
    /// names and weighs only the chosen pair — the third card is never in either launch.
    #[test]
    fn three_cards_with_two_chosen_name_only_the_pair_and_never_the_third() {
        use crate::hardware::{Devices, GpuFacts, GpuVendor};
        let card = |name: &str, mib: u64, free: u64| GpuFacts { name: name.into(), vendor: GpuVendor::Nvidia, vram_total_mib: mib, vram_free_mib: Some(free), compute_capability: Some((8, 9)), driver_version: None, uuid: None };
        let hw = HardwareFacts {
            gpus: vec![card("card A", 8192, 7000), card("card B", 12288, 11000), card("card C", 16303, 15000)],
            ram_total_bytes: 64 << 30,
            ram_free_bytes: Some(48 << 30),
        };
        let t = tempfile::tempdir().unwrap();
        let b = sample_build(t.path(), Backend::Cuda12, "strata.exe");
        // a list flag with no documented split: one card, the best of the chosen pair (card C), and never the card that was not chosen
        crate::multigpu::remember_help(&b.server_exe, crate::multigpu::parse_help("  --gpu LIST           run on these GPUs, comma-separated nvidia-smi/PCI indices (default: every
"));
        let opts = LaunchOptions { tuning: Tuning { devices: Some(Devices::Cards(vec![0, 2])), ..Default::default() }, ..Default::default() };
        let plan = device_plan(&b, &opts, &hw, false, false);
        assert_eq!(plan.effective.indices, [2], "{plan:?}");
        assert_eq!(plan.args, ["--gpu", "2"], "the chosen pair's best card, and not the third: {plan:?}");
        assert_eq!(plan.memory(&hw), crate::gpuplan::GpuMemory::Known { total_mib: 16303, free_mib: Some(15000) });
        // a tensor split: the weights are the pair's video memory, and the third card is not in the list
        let t2 = tempfile::tempdir().unwrap();
        let b2 = sample_build(t2.path(), Backend::Cuda12, "strata.exe");
        crate::multigpu::remember_help(
            &b2.server_exe,
            crate::multigpu::parse_help("      --layer-split string      how the layers are split: none, layer, row or auto (default \"auto\")
      --tensor-split string     fraction of the model per device, for example 0.6,0.4
"),
        );
        let plan = device_plan(&b2, &opts, &hw, false, false);
        assert_eq!(plan.args, ["--layer-split", "auto", "--tensor-split", "8192,16303"], "{plan:?}");
        assert!(!plan.args.iter().any(|a| a.contains("12288")), "the third card's memory is not in the weights: {plan:?}");
        assert_eq!(plan.effective.indices, [0, 2]);
        assert_eq!(plan.memory(&hw).free_bytes(), Some((7000 + 15000) << 20));
    }

    #[test]
    fn the_persons_own_device_arguments_win_over_the_generated_flags_and_the_figure_turns_unknown() {
        use crate::hardware::GpuSet;
        let t = tempfile::tempdir().unwrap();
        let b = sample_build(t.path(), Backend::Cuda12, "strata.exe");
        let hw = two_card_pc();
        crate::multigpu::remember_help(&b.server_exe, crate::multigpu::parse_help("  --gpu LIST           run on these GPUs, comma-separated nvidia-smi/PCI indices (default: every
"));
        let opts = LaunchOptions { extra_args: vec!["--gpu".into(), "1".into()], ..Default::default() };
        let plan = device_plan(&b, &opts, &hw, false, false);
        assert!(plan.args.is_empty(), "the person's `--gpu 1` is passed last, and Plinth adds none: {plan:?}");
        assert!(plan.unknown.is_some() && plan.effective.is_empty(), "{plan:?}");
        assert!(matches!(plan.memory(&hw), crate::gpuplan::GpuMemory::Unknown { .. }));
        assert_eq!(plan.estimate_set(&hw), GpuSet { indices: vec![1] }, "the estimate may use the best card, marked unknown");
        assert!(plan.notes.iter().any(|n| n.contains("passed last")), "{:?}", plan.notes);
        // a spread of the person's own: Plinth's spread steps back too
        let opts = LaunchOptions { extra_args: vec!["--layer-split".into(), "auto".into()], ..Default::default() };
        let plan = device_plan(&b, &opts, &hw, false, false);
        assert!(plan.args.is_empty(), "{plan:?}");
        assert!(plan.notes.iter().any(|n| n.contains("left out")), "{:?}", plan.notes);
    }

    #[test]
    fn a_build_that_could_not_be_asked_is_one_card_with_a_note_and_a_preview_runs_nothing() {
        use crate::hardware::GpuSet;
        let t = tempfile::tempdir().unwrap();
        let b = sample_build(t.path(), Backend::Cuda12, "strata.exe");
        let hw = two_card_pc();
        // no remembered help: a preview runs nothing, so the plan says what a real start would read
        let plan = device_plan(&b, &LaunchOptions::default(), &hw, false, false);
        assert_eq!(plan.effective.indices, [1], "the best card, not the first probed: {plan:?}");
        assert!(matches!(plan.supported, crate::gpuplan::Supported::Unknown));
        assert!(plan.notes.iter().any(|n| n.contains("A real start reads this build's own `--help`")), "{:?}", plan.notes);
        // a build that documents no device flag at all: the engine picks, and the figure is unknown, not the pair's sum
        crate::multigpu::remember_help(&b.server_exe, crate::multigpu::parse_help("  --model PATH  the pack
"));
        let plan = device_plan(&b, &LaunchOptions::default(), &hw, false, false);
        assert!(plan.effective.is_empty() && plan.unknown.is_some(), "{plan:?}");
        assert!(matches!(plan.estimate_set(&hw), GpuSet { ref indices } if indices.len() == 1));
        assert!(matches!(plan.memory(&hw), crate::gpuplan::GpuMemory::Unknown { .. }));
    }

    #[test]
    fn gguf_arguments_are_the_verified_ones() {
        let a = gguf_args(Path::new("pk"), Path::new("t.gguf"), Some(Path::new("s2.gguf")), Path::new("prof.bin"), 1024, &gpu(0), &verified(), false, &[]);
        let j = a.join(" ");
        assert!(j.contains("--gpu 0 --kv int8"), "{j}");
        assert!(j.starts_with("--pack pk --native t.gguf --native-dense-gguf t.gguf --ple-gguf s2.gguf --expert-profile prof.bin --expert-cache auto --spec 2 --max-context 1024"), "{j}");
        for want in ["--kv int8", "--vram-reserve-mib 1536", "--ple-io direct", "--ram-keep-gib 8", "--mmap-experts", "--conversation-cache-mib 0", "--pool-workers 0", "--prefill 256"] {
            assert!(j.contains(want), "{want} missing: {j}");
        }
    }

    #[test]
    fn an_unset_strata_memory_setting_keeps_the_engine_default_and_a_set_one_is_written() {
        // The engine's own policy is the authority when nobody set a value: the native route writes no `--vram-reserve` (the
        // engine's 640 / the control's WDDM value stands), and the GGUF route leaves reserve, RAM-keep and conversation cache
        // to the engine. The GGUF server needs a positive prefill; a native launch must not inherit that flag.
        let hw = HardwareFacts::default();
        let t = control::EngineTuning::for_engine(EngineId::Strata, &LaunchOptions::default(), &hw);
        let n = native_args(Path::new("p.strata"), Path::new("ple.gguf"), 1536, &device(0), &t, None, &[]).join(" ");
        assert!(!n.contains("--vram-reserve"), "unset native reserve leaves the engine policy: {n}");
        let g = gguf_args(Path::new("pk"), Path::new("t.gguf"), Some(Path::new("s2.gguf")), Path::new("prof.bin"), 1024, &gpu(0), &t, false, &[]).join(" ");
        for absent in ["--vram-reserve-mib", "--ram-keep-gib", "--conversation-cache-mib"] {
            assert!(!g.contains(absent), "{absent} is not Plinth's when nobody set it: {g}");
        }
        assert!(!n.contains("--prefill"), "native does not use the GGUF server default: {n}");
        assert_eq!(g.matches("--prefill 256").count(), 1, "GGUF serve needs a positive prefill: {g}");
        let extra = vec!["--prefill".into(), "1024".into()];
        let g_override = gguf_args(Path::new("pk"), Path::new("t.gguf"), None, Path::new("prof.bin"), 1024, &gpu(0), &t, false, &extra);
        assert_eq!(g_override.iter().filter(|a| *a == "--prefill").count(), 1);
        assert!(g_override.ends_with(&extra), "explicit extra value prevails: {g_override:?}");
        // a saved `0` is a choice too (cache off, reserve 0), and a number is passed as it is, never replaced by Plinth's default
        let set = LaunchOptions { tuning: Tuning { vram_reserve_mib: Some(0), conversation_cache_mib: Some(ConversationCache::Mib(0)), ram_keep_gib: Some(3), prefill: Some(512), ..Default::default() }, ..Default::default() };
        let t = control::EngineTuning::for_engine(EngineId::Strata, &set, &hw);
        let n = native_args(Path::new("p.strata"), Path::new("ple.gguf"), 1536, &device(0), &t, None, &[]).join(" ");
        assert!(n.ends_with("--vram-reserve 0"), "a saved reserve is not dropped: {n}");
        let g = gguf_args(Path::new("pk"), Path::new("t.gguf"), Some(Path::new("s2.gguf")), Path::new("prof.bin"), 1024, &gpu(0), &t, false, &[]).join(" ");
        for want in ["--vram-reserve-mib 0", "--prefill 512", "--ram-keep-gib 3", "--conversation-cache-mib 0"] {
            assert_eq!(g.matches(want).count(), 1, "{want} is written once: {g}");
        }
    }

    #[test]
    fn a_build_s_backend_comes_from_its_own_manifest_and_is_never_guessed_from_the_card() {
        // Custom/imported engine folders are recognised from their own `engine-component.json`/`BUILD.json`: the backend
        // word is the folder's, not inferred from a card or a DLL name. An unknown backend word is not recognised, so no
        // build is invented. The control word is that same backend (HIP -> hip, SYCL -> sycl, CUDA -> cuda).
        let cuda12 = serde_json::json!({"backend":"cuda","variant":"cuda12"});
        let cuda13 = serde_json::json!({"backend":"cuda"});
        let hip2 = serde_json::json!({"backend":"hip","archs":["gfx1030"]});
        let hip3 = serde_json::json!({"backend":"hip","archs":["gfx1100"]});
        let hip4 = serde_json::json!({"backend":"hip","archs":["gfx1200"]});
        let sycl = serde_json::json!({"backend":"sycl"});
        let rx7900 = serde_json::json!({"backend":"hip","variant":"rx7900","archs":["gfx1100","gfx1101","gfx1102"]});
        let halo = serde_json::json!({"backend":"hip","variant":"halo","archs":["gfx1151"]});
        for (comp, want) in [(&cuda12, Backend::Cuda12), (&cuda13, Backend::Cuda13), (&hip2, Backend::HipRdna2), (&hip3, Backend::HipRdna3), (&hip4, Backend::HipRdna4), (&sycl, Backend::Sycl), (&rx7900, Backend::HipRdna3), (&halo, Backend::HipIgpu)] {
            assert_eq!(component_backend(comp, &Value::Null), Some(want), "{comp}");
        }
        assert_eq!(component_backend(&serde_json::json!({"backend":"vulkan"}), &Value::Null), None, "an unknown backend is not guessed");
        assert_eq!(component_backend(&serde_json::json!({"backend":"hip","archs":["sm_89"]}), &Value::Null), None, "a HIP folder without a known gfx family is not guessed");
        for hip in [Backend::HipRdna1, Backend::HipRdna2, Backend::HipRdna3, Backend::HipRdna4, Backend::HipIgpu] {
            assert_eq!(control::control_backend(hip), "hip", "{hip:?}");
        }
        assert_eq!((control::control_backend(Backend::Cuda12), control::control_backend(Backend::Cuda13), control::control_backend(Backend::Sycl)), ("cuda", "cuda", "sycl"));
    }

    #[test]
    fn multi_family_hip_manifests_declare_every_gfx_family_without_changing_first() {
        let t = tempfile::tempdir().unwrap();
        let platform = host_manifest_platform().expect("host platform");
        let dir = unified_fixture(&t.path().join("multi"), platform, "0.1.84", Some("0.1.84"));
        let manifest = dir.join("engine-component.json");
        let original: Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
        for (archs, first, declared) in [
            (&["gfx1030", "gfx1201"][..], Backend::HipRdna2, vec![Backend::HipRdna2, Backend::HipRdna4]),
            (&["gfx1201", "gfx1030"], Backend::HipRdna4, vec![Backend::HipRdna4, Backend::HipRdna2]),
            (&["gfx1100", "gfx1030"], Backend::HipRdna3, vec![Backend::HipRdna3, Backend::HipRdna2]),
            (&["gfx1200", "gfx1201", "gfx1200"], Backend::HipRdna4, vec![Backend::HipRdna4]),
            (&["gfx1030", "gfx1100"], Backend::HipRdna2, vec![Backend::HipRdna2, Backend::HipRdna3]),
        ] {
            let mut m = original.clone();
            m["archs"] = serde_json::json!(archs);
            std::fs::write(&manifest, serde_json::to_vec_pretty(&m).unwrap()).unwrap();
            let info = detect_engine_for_platform(&dir, platform).expect("manifest metadata is valid");
            assert_eq!(info.backend, first, "{archs:?}");
            assert_eq!(info.backends, declared, "{archs:?}");
            for backend in [Backend::HipRdna2, Backend::HipRdna3, Backend::HipRdna4, Backend::Cuda13] {
                assert_eq!(info.declares_backend(backend), declared.contains(&backend), "{archs:?} {backend:?}");
            }
        }
        // Missing family and wrong backend are rejected by does-not-declare, never guessed.
        let mut missing = original.clone();
        missing["archs"] = serde_json::json!(["gfx1030", "gfx1100"]);
        std::fs::write(&manifest, serde_json::to_vec_pretty(&missing).unwrap()).unwrap();
        let info = detect_engine_for_platform(&dir, platform).unwrap();
        assert!(!info.declares_backend(Backend::HipRdna4));
        assert!(info.declares_backend(Backend::HipRdna2) && info.declares_backend(Backend::HipRdna3));
        let mut wrong = original.clone();
        wrong["backend"] = serde_json::json!("cuda");
        wrong["variant"] = serde_json::json!("cuda13");
        wrong["archs"] = serde_json::json!(["sm_89"]);
        std::fs::write(&manifest, serde_json::to_vec_pretty(&wrong).unwrap()).unwrap();
        let info = detect_engine_for_platform(&dir, platform).unwrap();
        assert_eq!(info.declares_backend(Backend::Cuda13), true);
        assert!(!info.declares_backend(Backend::HipRdna4));
    }

    #[test]
    fn gguf_spec_respects_drafting_off_and_raw_arguments() {
        let mut opts = LaunchOptions::default();
        opts.tuning.drafting = Some(Drafting::Off);
        assert_eq!(gguf_extra(&opts).as_ref(), ["--spec", "0"]);
        opts.extra_args = vec!["--spec=3".into()];
        assert_eq!(gguf_extra(&opts).as_ref(), ["--spec=3"]);
    }

    #[test]
    fn explicit_inference_arguments_reach_both_strata_routes_once() {
        let hw = HardwareFacts::default();
        for extra in [
            vec!["--parallel".to_string(), "4".to_string()],
            vec!["--mtp".to_string(), "Qwen4-35B-A3B-MTP.strata".to_string(), "--spec".to_string(), "2".to_string()],
        ] {
            check_extra_args_for(EngineId::Strata, true, &extra).expect("the plan accepts the native extra argument");
            let a = native_args(Path::new("p.strata"), Path::new("ple.gguf"), 1536, &device(0), &verified(), None, &extra);
            assert_eq!(&a[a.len() - extra.len()..], extra.as_slice(), "the person's arguments are last: {a:?}");
        }
        for (native, word) in [(true, "fp8"), (true, "k8v4"), (false, "fp8"), (false, "k8v4")] {
            let (ctx, reserve) = if native { ("--max-ctx", "--vram-reserve") } else { ("--max-context", "--vram-reserve-mib") };
            let extra = ["--kv", word, ctx, "262144", reserve, "1024"].map(String::from).to_vec();
            check_extra_args_for(EngineId::Strata, native, &extra).unwrap();
            let opts = LaunchOptions { extra_args: extra.clone(), ..Default::default() };
            let t = control::EngineTuning::for_engine(EngineId::Strata, &opts, &hw);
            assert_eq!(t.vram_reserve_mib, Some(1024));
            let args = if native {
                native_args(Path::new("p.strata"), Path::new("ple.gguf"), 1536, &device(0), &t, None, &extra)
            } else {
                gguf_args(Path::new("pk"), Path::new("t.gguf"), None, Path::new("prof.bin"), 1024, &gpu(0), &t, false, &extra)
            };
            assert!(args.ends_with(&extra));
            for flag in ["--kv", ctx, reserve] {
                assert_eq!(args.iter().filter(|a| *a == flag).count(), 1, "{args:?}");
            }
        }
        let own = vec!["--conversation-cache-mib".to_string(), "2048".to_string()];
        assert!(check_extra_args_for(EngineId::Strata, false, &own).is_ok());
        let t = control::EngineTuning::for_engine(EngineId::Strata, &LaunchOptions { extra_args: own.clone(), ..Default::default() }, &hw);
        assert_eq!(t.conversation_cache, None);
        assert!(gguf_args(Path::new("pk"), Path::new("t.gguf"), None, Path::new("prof.bin"), 1024, &gpu(0), &t, false, &own).join(" ").ends_with("--conversation-cache-mib 2048"));
    }

    #[test]
    fn the_experts_are_mapped_unless_an_explicit_off_leaves_the_flag_out() {
        // The one place the choice is decided: unset is Plinth's default, which is the mapping every earlier start had.
        let hw = HardwareFacts::default();
        assert!(control::EngineTuning::for_engine(EngineId::Strata, &LaunchOptions::default(), &hw).mmap_experts);
        let off = LaunchOptions { tuning: Tuning { mmap_experts: Some(false), ..Default::default() }, ..Default::default() };
        assert!(!control::EngineTuning::for_engine(EngineId::Strata, &off, &hw).mmap_experts);
        let on = LaunchOptions { tuning: Tuning { mmap_experts: Some(true), ..Default::default() }, ..Default::default() };
        assert!(control::EngineTuning::for_engine(EngineId::Strata, &on, &hw).mmap_experts);
        // On is the verified line; off is the same line without the switch (the engine then loads every expert into RAM,
        // Strata's own control words), so exactly one flag moves.
        let mut t = verified();
        t.mmap_experts = true;
        let yes = gguf_args(Path::new("pk"), Path::new("t.gguf"), Some(Path::new("s2.gguf")), Path::new("prof.bin"), 1024, &gpu(0), &t, false, &[]).join(" ");
        let mut t = verified();
        t.mmap_experts = false;
        let no = gguf_args(Path::new("pk"), Path::new("t.gguf"), Some(Path::new("s2.gguf")), Path::new("prof.bin"), 1024, &gpu(0), &t, false, &[]).join(" ");
        assert!(!no.contains("--mmap-experts"), "{no}");
        assert_eq!(no, yes.replace(" --mmap-experts", ""), "off changes one flag and nothing else");
        // A person's own switch comes last and is the one that runs; Plinth writes none of its own in that case either, so the
        // engine gets exactly one copy. The same holds when the control would otherwise write the flag (the default), which is the
        // no-doubling rule the other GGUF flags follow (issue #362's `gguf_args`).
        let extra = ["--mmap-experts".to_string()];
        let mut t = verified();
        t.mmap_experts = false;
        let theirs = gguf_args(Path::new("pk"), Path::new("t.gguf"), Some(Path::new("s2.gguf")), Path::new("prof.bin"), 1024, &gpu(0), &t, false, &extra).join(" ");
        assert_eq!(theirs, format!("{no} --mmap-experts"), "their switch is appended as any other extra argument");
        let mut t = verified();
        t.mmap_experts = true;
        let both = gguf_args(Path::new("pk"), Path::new("t.gguf"), Some(Path::new("s2.gguf")), Path::new("prof.bin"), 1024, &gpu(0), &t, false, &extra).join(" ");
        assert_eq!(both.matches("--mmap-experts").count(), 1, "one switch, not two: {both}");
        assert_eq!(both, format!("{} --mmap-experts", yes.replace(" --mmap-experts", "")));
    }

    #[test]
    fn an_off_switch_with_the_persons_own_flag_says_in_the_plan_which_one_runs() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        engine_with_reader(&lib, t.path());
        let m = qwen4_set(&t.path().join("model"), "UD-Q4_K_XL");
        let a = StrataAdapter::new(lib);
        let opts = LaunchOptions {
            tuning: Tuning { mmap_experts: Some(false), ..Default::default() },
            extra_args: vec!["--mmap-experts".into()],
            ..Default::default()
        };
        let plan = a.plan(&m, &opts).unwrap();
        let w = plan.warnings.iter().find(|w| w.contains("--mmap-experts")).unwrap_or_else(|| panic!("{:?}", plan.warnings));
        assert!(w.contains("extra arguments") && w.contains("off"), "the plan says which one runs: {w}");
    }

    #[test]
    fn a_hip_gguf_start_keeps_the_backend_the_readers_choices_and_one_expert_switch() {
        // The cross point of #362 and #377 in one start, which neither branch alone could show: the control server is told the
        // build's own backend, the run config carries the reader's device and image limit, and the command line carries the
        // person's own `--mmap-experts` exactly once. The saved switch says off while their flag says mapped; the launch is
        // theirs, and the two values stay two values (the file keeps both, the start has one answer).
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        engine_with_reader(&lib, t.path());
        let dir = t.path().join("model");
        let m = qwen4_set(&dir, "UD-Q4_K_XL");
        let _projector = projector_next_to(&dir);
        let opts = LaunchOptions {
            tuning: Tuning { mmap_experts: Some(false), vision_gpu: Some(true), vision_max_tokens: Some(0), ..Default::default() },
            extra_args: vec!["--mmap-experts".into()],
            ..Default::default()
        };
        let (_plan, mut prepared, _spec) = crate::qwen4_tests::plan_prepare_and_launch_with_opts(&lib, t.path(), &m, &opts).unwrap();
        // the same start on a HIP card: this is the word the control server reads for its own device binding
        prepared.build.build.backend = Backend::HipRdna4;
        let a = StrataAdapter::new(lib.clone());
        let preset = a.presets().remove(0);
        let cfg = run_config(&a.spec_of(&prepared, &preset, &HardwareFacts::default(), false));
        assert_eq!(cfg["backend"], "hip", "the control server is told the build's own backend: {cfg}");
        assert_eq!(cfg["arch"], "qwen4exp_q4_lite", "and still the route's own arch: {cfg}");
        assert_eq!(
            (cfg["vision"]["gpu"].as_bool(), cfg["vision"]["max_tokens"].as_u64()),
            (Some(true), Some(0)),
            "the reader's card and the engine's own no-limit word, never Plinth's 300: {cfg}"
        );
        assert_eq!(cfg["vision"]["threads"].as_u64(), Some(u64::from(crate::hardware::physical_cores())), "the thread count stays Plinth's own: {cfg}");
        let args = args_of(&cfg);
        assert_eq!(args.iter().filter(|a| a.as_str() == "--mmap-experts").count(), 1, "one switch, never two: {args:?}");
        assert_eq!(args.last().map(String::as_str), Some("--vision"), "the bare flag is still last: {args:?}");
        assert_eq!(args[args.len() - 2], "--mmap-experts", "their own switch is the one that runs, and it comes last: {args:?}");
    }

    #[test]
    fn the_vision_section_takes_the_readers_device_and_image_budget_and_nothing_set_is_the_old_start() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        engine_with_reader(&lib, t.path());
        let dir = t.path().join("model");
        let m = qwen4_set(&dir, "UD-Q4_K_XL");
        let _projector = projector_next_to(&dir);

        // Nothing set: the CPU reader with 300 image tokens and every physical core, exactly as before, and the same engine line.
        let (_plan0, _prepared0, spec0) = crate::qwen4_tests::plan_prepare_and_launch_with_opts(&lib, t.path(), &m, &LaunchOptions::default()).unwrap();
        let plain = run_config(&spec0);
        assert_eq!((plain["vision"]["gpu"].as_bool(), plain["vision"]["max_tokens"].as_u64(), plain["vision"]["threads"].as_u64()), (Some(false), Some(300), Some(u64::from(crate::hardware::physical_cores()))));
        let args0 = args_of(&plain);

        // GPU and a budget: the section the control reads, the same threads, and the engine's own line untouched.
        let opts = LaunchOptions { tuning: Tuning { vision_gpu: Some(true), vision_max_tokens: Some(1024), ..Default::default() }, ..Default::default() };
        let (plan, prepared, spec) = crate::qwen4_tests::plan_prepare_and_launch_with_opts(&lib, t.path(), &m, &opts).unwrap();
        let cfg = run_config(&spec);
        assert_eq!((cfg["vision"]["gpu"].as_bool(), cfg["vision"]["max_tokens"].as_u64()), (Some(true), Some(1024)));
        assert_eq!(cfg["vision"]["threads"].as_u64(), Some(u64::from(crate::hardware::physical_cores())), "the reader's thread count stays Plinth's own");
        assert_eq!(args_of(&cfg), args0, "the engine's own arguments do not move for the reader's device");
        let step = plan.steps.iter().find(|s| s.starts_with("Images are on:")).unwrap_or_else(|| panic!("{:?}", plan.steps));
        assert!(step.contains("on the card"), "the plan says where the reader runs: {step}");
        let notes = StrataAdapter::new(lib.clone()).launch_notes(&prepared, &HardwareFacts::default());
        let note = notes.iter().find(|n| n.contains("Images are on")).expect("the launch note");
        assert!(note.contains("on the card") && !note.contains("no video memory"), "the launch note says the same: {note}");

        // 0 is the engine's own "no limit", written as itself and never turned into Plinth's 300.
        let zero = LaunchOptions { tuning: Tuning { vision_max_tokens: Some(0), ..Default::default() }, ..Default::default() };
        let (_p, _pr, spec) = crate::qwen4_tests::plan_prepare_and_launch_with_opts(&lib, t.path(), &m, &zero).unwrap();
        assert_eq!(run_config(&spec)["vision"]["max_tokens"].as_u64(), Some(0));

        // Pictures off: no section even when the device choice is still saved (a saved choice never turns pictures on).
        let off = LaunchOptions { mmproj: Some(MmprojChoice::Off), tuning: Tuning { vision_gpu: Some(true), ..Default::default() }, ..Default::default() };
        let (_p, _pr, spec) = crate::qwen4_tests::plan_prepare_and_launch_with_opts(&lib, t.path(), &m, &off).unwrap();
        assert!(run_config(&spec).get("vision").is_none());

        // The other combination: pictures on (the projector is there) and the expert switch off. The engine's own line is the one
        // without `--mmap-experts`, and the bare `--vision` is still last (the control server's walker eats what follows it).
        let off_mmap = LaunchOptions { tuning: Tuning { mmap_experts: Some(false), ..Default::default() }, ..Default::default() };
        let (_p, _pr, spec) = crate::qwen4_tests::plan_prepare_and_launch_with_opts(&lib, t.path(), &m, &off_mmap).unwrap();
        let args = args_of(&run_config(&spec));
        assert!(!args.iter().any(|a| a == "--mmap-experts"), "{args:?}");
        assert_eq!(args.last().map(String::as_str), Some("--vision"), "{args:?}");
    }

    #[test]
    fn a_persons_own_engine_values_are_written_once_and_win() {
        // The extra arguments are appended last and are the effective ones. Plinth must not write a second copy of a flag the
        // person already named: each value is present once, and it is theirs (the same rule `--kv` and the conversation cache
        // already follow). This is the line a start really hands the engine.
        let extra = [
            "--expert-cache".to_string(), "12".to_string(),
            "--spec".to_string(), "4".to_string(),
            "--pool-workers".to_string(), "4".to_string(),
            "--prefill".to_string(), "512".to_string(),
            "--ple-io".to_string(), "mmap".to_string(),
            "--ram-keep-gib".to_string(), "3".to_string(),
            "--mmap-experts".to_string(),
        ];
        // The plan's own extra-argument layer, not only the builder: all seven are accepted for the GGUF route, so a person
        // can reach them through the real editor/profile path.
        check_extra_args_for(EngineId::Strata, false, &extra).expect("the plan's extra-argument layer accepts all seven");
        let a = gguf_args(Path::new("pk"), Path::new("t.gguf"), Some(Path::new("s2.gguf")), Path::new("prof.bin"), 2048, &gpu(0), &verified(), false, &extra);
        let j = a.join(" ");
        for (flag, value) in [
            ("--expert-cache", "12"),
            ("--spec", "4"),
            ("--pool-workers", "4"),
            ("--prefill", "512"),
            ("--ple-io", "mmap"),
            ("--ram-keep-gib", "3"),
        ] {
            assert_eq!(a.iter().filter(|x| x.as_str() == flag).count(), 1, "{flag} must be written once: {j}");
            assert!(j.contains(&format!("{flag} {value}")), "the person's {flag} {value} is the one that runs: {j}");
        }
        assert_eq!(a.iter().filter(|x| x.as_str() == "--mmap-experts").count(), 1, "a switch the person named is not doubled: {j}");
        for plinths in ["--expert-cache auto", "--spec 2", "--pool-workers 0", "--prefill 256", "--ple-io direct", "--ram-keep-gib 8"] {
            assert!(!j.contains(plinths), "Plinth's {plinths} is left out: {j}");
        }
    }

    #[test]
    fn the_gguf_route_takes_the_settings_the_engine_has_options_for() {
        let mut t = verified();
        t.vram_reserve_mib = Some(512);
        t.ram_keep_gib = Some(3);
        t.pool_workers = 2;
        t.prefill = Some(512);
        t.conversation_cache = Some(ConversationCache::Mib(4096));
        t.kv = Some("fp16");
        let j = gguf_args(Path::new("pk"), Path::new("t.gguf"), Some(Path::new("s2.gguf")), Path::new("prof.bin"), 2048, &gpu(0), &t, false, &[]).join(" ");
        for want in ["--kv fp16", "--vram-reserve-mib 512", "--ram-keep-gib 3", "--pool-workers 2", "--prefill 512", "--conversation-cache-mib 4096"] {
            assert!(j.contains(want), "{want} missing: {j}");
        }
    }

    #[test]
    fn a_cache_format_and_a_conversation_cache_word_strata_does_not_have_are_refused_in_the_plan() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        engine_with_reader(&lib, t.path());
        let a = StrataAdapter::new(lib);
        let m = qwen4_set(&t.path().join("model"), "UD-Q4_K_XL");
        // nvfp4 is PolyStrata's format: the plan names it, before anything is prepared, converted or started (and it is a format
        // decision, not a hardware one: the engine that has the format is the one that decides whether the card can take it)
        let o = LaunchOptions { tuning: Tuning { cache_type: Some(CacheType::Nvfp4), ..Default::default() }, ..Default::default() };
        let e = a.plan(&m, &o).unwrap_err().to_string();
        assert!(e.contains("nvfp4") && e.contains("PolyStrata") && e.contains("f16"), "{e}");
        // `auto` is PolyStrata's own sizing of the conversation cache; Strata takes a number of MiB
        let o = LaunchOptions { tuning: Tuning { conversation_cache_mib: Some(ConversationCache::Auto), ..Default::default() }, ..Default::default() };
        let e = a.plan(&m, &o).unwrap_err().to_string();
        assert!(e.contains("auto") && e.contains("PolyStrata") && e.contains("number of MiB"), "{e}");
        // the formats and the numbers Strata does take are planned exactly as before
        let o = LaunchOptions {
            tuning: Tuning { cache_type: Some(CacheType::Q4_0), conversation_cache_mib: Some(ConversationCache::Mib(0)), ..Default::default() },
            ..Default::default()
        };
        assert!(a.plan(&m, &o).is_ok());
    }

    #[test]
    fn gguf_conversion_plan_refuses_a_known_wrong_architecture_before_estimating_writes() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let build = engine_with_reader(&lib, t.path());
        let a = StrataAdapter::new(lib);
        let model_dir = t.path().join("model");
        std::fs::create_dir(&model_dir).unwrap();
        let incompatible = model_dir.join("qwen35moe.gguf");
        std::fs::write(
            &incompatible,
            crate::gguf::testutil::Builder::new().str("general.architecture", "qwen35moe").tensor("t").build(),
        ).unwrap();
        let mut m = ModelFiles::from_gguf(&incompatible).unwrap();
        assert_eq!(m.facts.architecture.as_deref(), Some("qwen35moe"));
        assert!(matches!(a.plan(&m, &LaunchOptions::default()), Err(Error::Unsupported(reason))
            if reason.contains("qwen35moe") && reason.contains("qwen4exp")));
        assert!(matches!(a.gguf_job(&build, &m), Err(Error::Unsupported(_))));

        // Missing architecture information keeps the existing advisory path.
        m.facts.architecture = None;
        assert!(a.gguf_job(&build, &m).is_ok());
        let compatible = qwen4_set(&t.path().join("qwen4"), "UD-Q4_K_XL");
        assert!(a.plan(&compatible, &LaunchOptions::default()).is_ok());
    }

    #[test]
    fn probe_support_states_the_scope_and_another_model_is_a_warning() {
        let t = tempfile::tempdir().unwrap();
        let a = StrataAdapter::new(Library::new(t.path()));
        let hw = HardwareFacts::default();
        let s = a.probe_support(&hw);
        assert_eq!(s.level, SupportLevel::Unsupported);
        assert!(s.reasons[0].contains("only been verified with one model") && s.reasons[0].contains("Qwen4-35B-A3B"), "{:?}", s.reasons);
        let m = ModelFiles {
            name: "x".into(),
            shards: vec![PathBuf::from("x.gguf")],
            total_bytes: 1,
            facts: crate::gguf::GgufFacts { architecture: Some("llama".into()), ..Default::default() },
            companions: vec![],
        };
        let s = a.probe_model(&m, &hw);
        // the level is the hardware gate (no NVIDIA card here); the model is a warning, offered to the user
        assert_eq!(s.level, SupportLevel::Unsupported);
        assert!(!s.reasons.iter().any(|r| r.contains("\"llama\"")), "{:?}", s.reasons);
        assert!(s.warnings[0].contains("Only verified with Qwen4-35B-A3B") && s.warnings[0].contains("llama"), "{:?}", s.warnings);
        // on a PC that passes the gate, the engine is offered for the same file
        let gpu = crate::hardware::GpuFacts { name: "RTX 5070 Ti".into(), vendor: crate::hardware::GpuVendor::Nvidia, vram_total_mib: 16303, vram_free_mib: None, compute_capability: Some((12, 0)), driver_version: Some("621.40".into()), uuid: None };
        let hw = HardwareFacts { gpus: vec![gpu], ram_total_bytes: 32 << 30, ram_free_bytes: None };
        let s = a.probe_model(&m, &hw);
        assert_ne!(s.level, SupportLevel::Unsupported, "{:?}", s.reasons);
        // the plan does not refuse the model either (with no build installed it stops at that)
        let e = a.plan(&m, &LaunchOptions::default()).unwrap_err().to_string();
        assert!(!e.contains("only been verified"), "{e}");
    }

    #[test]
    fn probe_model_with_cause_uses_one_native_probe_and_matches_probe_model() {
        use plinth_core::msg::HasCode;
        let t = tempfile::tempdir().unwrap();
        let a = StrataAdapter::new(Library::new(t.path()));
        let hw = HardwareFacts::default();
        let pack = t.path().join("renamed.strata");
        std::fs::write(&pack, b"pack").unwrap();
        let m = qwen4::native_model(&pack).unwrap();
        let expected = qwen4::native_requirement(&m).unwrap_err();
        qwen4::NATIVE_REQUIREMENT_CALLS.with(|calls| calls.set(0));
        let (support, cause) = a.probe_model_with_cause(&m, &hw);
        assert_eq!(qwen4::NATIVE_REQUIREMENT_CALLS.with(|calls| calls.get()), 1, "one native_requirement probe yields both values");
        assert_eq!(support.level, SupportLevel::Unsupported);
        assert_eq!(cause, Some(expected.coded().code));
        assert_eq!(support.reasons, vec![expected.to_string()], "support reason and cause code come from the same refusal");
        assert_eq!(support, a.probe_model(&m, &hw), "existing probe_model answer is unchanged");
        assert_eq!(support.warnings, qwen4::native_warnings(&m));

        let gguf = ModelFiles {
            name: "x".into(),
            shards: vec![PathBuf::from("x.gguf")],
            total_bytes: 1,
            facts: crate::gguf::GgufFacts { architecture: Some("llama".into()), ..Default::default() },
            companions: vec![],
        };
        let (gguf_support, gguf_cause) = a.probe_model_with_cause(&gguf, &hw);
        assert_eq!(gguf_cause, None, "the GGUF route carries no native refusal code");
        assert_eq!(gguf_support, a.probe_model(&gguf, &hw));
    }

    #[test]
    fn install_is_not_offered_and_no_build_is_recommended() {
        let t = tempfile::tempdir().unwrap();
        let a = StrataAdapter::new(Library::new(t.path()));
        assert!(a.recommend_build(&HardwareFacts::default()).is_none());
        assert!(a.installed().is_empty());
        assert!(a.discover_existing().is_empty());
    }

    /// Writes `name` with `bytes` under `dir` and returns its (size, sha256) for a fixture manifest.
    fn fixture_file(dir: &Path, name: &str, bytes: &[u8]) -> (u64, String) {
        std::fs::write(dir.join(name), bytes).unwrap();
        (bytes.len() as u64, plinth_core::hash::sha256_bytes(bytes))
    }

    fn upstream_manifest(files: &[(&str, u64, &str)]) -> String {
        let entries: Vec<String> = files.iter().map(|(p, size, sha)| format!(r#"{{"path":"{p}","sha256":"{sha}","bytes":{size}}}"#)).collect();
        format!(r#"{{"schema_version":2,"id":"strata-engine","name":"strata-engine","version":"0.1.56","platform":"windows-x86_64","backend":"cuda","archs":["sm_60","sm_75","sm_89"],"entrypoint":"strata.exe","variant":"cuda12","files":[{}],"signature":{{"alg":"ed25519","key_id":"5d1bc23abbeffd0d","value":"AAAA"}}}}"#, entries.join(","))
    }

    /// A fixture upstream package (0.1.56 shape) below a scan root.
    fn upstream_folder(scan: &Path) -> PathBuf {
        upstream_folder_at(&scan.join("strata-engine-0.1.56"))
    }

    /// A fixture upstream package (0.1.56 shape) at `dir`: strata.exe + BUILD.json + signature-less files the manifest lists.
    fn upstream_folder_at(dir: &Path) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let (s1, h1) = fixture_file(&dir, "strata.exe", b"strata-exe-0.1.56");
        let (s2, h2) = fixture_file(&dir, "strata-vision.exe", b"vision");
        let (s3, h3) = fixture_file(&dir, "strata_kq.dll", b"kq");
        let build = br#"{"version":"0.1.56","commit":"06698c674673","archs":[60,75,89],"cuda":"12.9","vision":"gpu-cuda12"}"#;
        let (s4, h4) = fixture_file(&dir, "BUILD.json", build);
        std::fs::write(dir.join("engine-component.json"), upstream_manifest(&[("strata.exe", s1, &h1), ("BUILD.json", s4, &h4), ("strata-vision.exe", s2, &h2), ("strata_kq.dll", s3, &h3)])).unwrap();
        dir.to_path_buf()
    }

    /// A q4-lite package at `dir` (both executables and their receipt hashes, version `version`, CUDA 12).
    fn q4_lite_folder_at(dir: &Path, version: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let (q4_size, q4_sha) = fixture_file(dir, "strata-q4-lite.exe", b"q4-lite-fixture");
        let (gguf_size, gguf_sha) = fixture_file(dir, "strata.exe", b"q4-lite-gguf-fixture");
        let build = format!(r#"{{"version":"{version}","backend":"cuda12","commit":"fixture"}}"#);
        let (build_size, build_sha) = fixture_file(dir, "BUILD.json", build.as_bytes());
        let manifest = format!(
            r#"{{"version":"{version}","backend":"cuda12","files":[{{"path":"strata-q4-lite.exe","bytes":{q4_size},"sha256":"{q4_sha}"}},{{"path":"strata.exe","bytes":{gguf_size},"sha256":"{gguf_sha}"}},{{"path":"BUILD.json","bytes":{build_size},"sha256":"{build_sha}"}}]}}"#
        );
        std::fs::write(dir.join("engine-component.json"), manifest).unwrap();
        dir.to_path_buf()
    }

    /// An upstream `strata-engine` package at `dir` with an arbitrary version (CUDA 12).
    fn upstream_folder_version(dir: &Path, version: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let (s1, h1) = fixture_file(dir, "strata.exe", b"strata-exe-fixture");
        let (s2, h2) = fixture_file(dir, "strata-vision.exe", b"vision");
        let (s3, h3) = fixture_file(dir, "strata_kq.dll", b"kq");
        let build = format!(r#"{{"version":"{version}","commit":"fixture","archs":[60,75,89],"cuda":"12.9","vision":"gpu-cuda12"}}"#);
        let (s4, h4) = fixture_file(dir, "BUILD.json", build.as_bytes());
        let manifest = format!(
            r#"{{"schema_version":2,"id":"strata-engine","name":"strata-engine","version":"{version}","platform":"windows-x86_64","backend":"cuda","archs":["sm_60","sm_75","sm_89"],"entrypoint":"strata.exe","variant":"cuda12","files":[{{"path":"strata.exe","sha256":"{h1}","bytes":{s1}}},{{"path":"BUILD.json","sha256":"{h4}","bytes":{s4}}},{{"path":"strata-vision.exe","sha256":"{h2}","bytes":{s2}}},{{"path":"strata_kq.dll","sha256":"{h3}","bytes":{s3}}}],"signature":{{"alg":"ed25519","key_id":"fixture","value":"AAAA"}}}}"#
        );
        std::fs::write(dir.join("engine-component.json"), manifest).unwrap();
        dir.to_path_buf()
    }

    fn tree_digests(root: &Path) -> std::collections::BTreeMap<String, (u64, String)> {
        fn walk(base: &Path, dir: &Path, out: &mut std::collections::BTreeMap<String, (u64, String)>) {
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(base, &p, out);
                } else if let Ok(bytes) = std::fs::read(&p) {
                    out.insert(p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"), (bytes.len() as u64, plinth_core::hash::sha256_bytes(&bytes)));
                }
            }
        }
        let mut out = std::collections::BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    #[test]
    fn a_conflicting_strata_package_shape_is_refused_before_writing_in_both_directions() {
        for existing_q4 in [true, false] {
            let t = tempfile::tempdir().unwrap();
            let lib = Library::new(t.path().join("lib"));
            let scan_existing = t.path().join("existing");
            std::fs::create_dir_all(&scan_existing).unwrap();
            terminal_bundle(&scan_existing.join("terminal"));
            let existing_dir = if existing_q4 {
                q4_lite_folder_at(&scan_existing.join("pkg"), "0.1.81")
            } else {
                upstream_folder_version(&scan_existing.join("pkg"), "0.1.81")
            };
            let source_before = tree_digests(&existing_dir);
            let a = StrataAdapter::new(lib.clone()).with_scan_dir(&scan_existing, "a folder you added");
            let found = a.discover_existing();
            assert_eq!(found.len(), 1, "{found:?}");
            let first = a.import(&found[0], &crate::adapter::NoProgress).unwrap();
            let dest = lib.build_dir(EngineId::Strata, "0.1.81-cuda12");
            assert_eq!(first.root, dest);
            let existing_before = tree_digests(&first.root);
            let existing_json_before = std::fs::read(first.root.join("engine.json")).unwrap();
            let existing_refs = first.components.clone();
            let existing_exe = first.server_exe.clone();
            // same-package idempotency: the same folder imports again to the same build with nothing changed
            let again = a.import(&found[0], &crate::adapter::NoProgress).unwrap();
            assert_eq!(again.root, first.root);
            assert_eq!(tree_digests(&first.root), existing_before);
            assert_eq!(tree_digests(&existing_dir), source_before);
            // the other package shape for the same version and backend, in its own scan root
            let scan_other = t.path().join("other");
            std::fs::create_dir_all(&scan_other).unwrap();
            terminal_bundle(&scan_other.join("terminal"));
            let other_dir = if existing_q4 {
                upstream_folder_version(&scan_other.join("pkg"), "0.1.81")
            } else {
                q4_lite_folder_at(&scan_other.join("pkg"), "0.1.81")
            };
            let other_before = tree_digests(&other_dir);
            let b = StrataAdapter::new(lib.clone()).with_scan_dir(&scan_other, "another folder");
            let other_found = b.discover_existing();
            assert_eq!(other_found.len(), 1, "{other_found:?}");
            let err = b.import(&other_found[0], &crate::adapter::NoProgress).unwrap_err();
            let text = err.to_string();
            assert!(matches!(err, Error::ImportConflict(_)), "{err:?}");
            assert!(text.contains("already in the library") && text.contains("0.1.81") && text.contains("cuda12"), "{text}");
            assert!(text.contains("q4-lite") && text.contains("strata-engine"), "{text}");
            assert!(text.contains(&other_dir.display().to_string()), "{text}");
            // nothing in the existing build, its record or its references changed
            assert_eq!(tree_digests(&first.root), existing_before);
            assert_eq!(std::fs::read(first.root.join("engine.json")).unwrap(), existing_json_before);
            let after = engine_build::installed_from(&first.root).unwrap();
            assert_eq!(after.components, existing_refs);
            assert_eq!(after.server_exe, existing_exe);
            assert_eq!(after.mode, first.mode);
            // the candidate source stayed as it was, and no second folder was written
            assert_eq!(tree_digests(&other_dir), other_before);
            let names: Vec<String> = std::fs::read_dir(lib.engines_dir(EngineId::Strata))
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            assert_eq!(names, ["0.1.81-cuda12"]);
        }
    }

    #[test]
    fn a_leftover_q4_binary_does_not_change_the_upstream_shape_or_hide_a_real_conflict() {
        // an upstream manifest names strata.exe, while an unlisted leftover q4-lite executable sits beside it
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let scan_upstream = t.path().join("upstream-scan");
        std::fs::create_dir_all(&scan_upstream).unwrap();
        terminal_bundle(&scan_upstream.join("terminal"));
        let upstream_dir = upstream_folder_version(&scan_upstream.join("pkg"), "0.1.81");
        std::fs::write(upstream_dir.join("strata-q4-lite.exe"), b"leftover q4 binary not in the manifest").unwrap();
        let upstream_before = tree_digests(&upstream_dir);
        let a = StrataAdapter::new(lib.clone()).with_scan_dir(&scan_upstream, "a folder you added");
        let found = a.discover_existing();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].server_exe, upstream_dir.join("strata.exe"), "the manifest entrypoint is the server executable");
        assert!(found[0].components.get("gguf_exe").is_none(), "an upstream package has no q4 gguf component: {:?}", found[0].components);
        let first = a.import(&found[0], &crate::adapter::NoProgress).unwrap();
        assert!(first.server_exe.ends_with("strata.exe"));
        assert!(first.components.get("gguf_exe").is_none());
        let installed_json: Value = serde_json::from_slice(&std::fs::read(first.root.join("engine.json")).unwrap()).unwrap();
        assert_eq!(installed_json["server_exe"], "strata.exe", "{installed_json}");
        assert!(installed_json["components"].get("gguf_exe").is_none(), "{installed_json}");
        assert_eq!(tree_digests(&upstream_dir), upstream_before, "the source folder is untouched");
        let existing_before = tree_digests(&first.root);

        // a real q4-lite package of the same version/backend is still refused against the upstream build
        let scan_q4 = t.path().join("q4-scan");
        std::fs::create_dir_all(&scan_q4).unwrap();
        terminal_bundle(&scan_q4.join("terminal"));
        let q4_dir = q4_lite_folder_at(&scan_q4.join("pkg"), "0.1.81");
        let q4_before = tree_digests(&q4_dir);
        let b = StrataAdapter::new(lib.clone()).with_scan_dir(&scan_q4, "another folder");
        let q4_found = b.discover_existing();
        assert_eq!(q4_found.len(), 1, "{q4_found:?}");
        let err = b.import(&q4_found[0], &crate::adapter::NoProgress).unwrap_err();
        assert!(matches!(err, Error::ImportConflict(_)), "{err:?}");
        assert_eq!(tree_digests(&first.root), existing_before);
        assert_eq!(tree_digests(&q4_dir), q4_before);

        // and the reverse direction: an existing q4-lite build still conflicts with an upstream folder carrying the leftover
        let t2 = tempfile::tempdir().unwrap();
        let lib2 = Library::new(t2.path().join("lib"));
        let scan_q4 = t2.path().join("q4");
        std::fs::create_dir_all(&scan_q4).unwrap();
        terminal_bundle(&scan_q4.join("terminal"));
        let q4_dir = q4_lite_folder_at(&scan_q4.join("pkg"), "0.1.81");
        let q4_source_before = tree_digests(&q4_dir);
        let q = StrataAdapter::new(lib2.clone()).with_scan_dir(&scan_q4, "a folder you added");
        let qfound = q.discover_existing();
        assert_eq!(qfound.len(), 1, "{qfound:?}");
        let q_build = q.import(&qfound[0], &crate::adapter::NoProgress).unwrap();
        let q_before = tree_digests(&q_build.root);
        let scan_upstream = t2.path().join("upstream");
        std::fs::create_dir_all(&scan_upstream).unwrap();
        terminal_bundle(&scan_upstream.join("terminal"));
        let upstream_dir = upstream_folder_version(&scan_upstream.join("pkg"), "0.1.81");
        std::fs::write(upstream_dir.join("strata-q4-lite.exe"), b"leftover q4 binary not in the manifest").unwrap();
        let up_before = tree_digests(&upstream_dir);
        let u = StrataAdapter::new(lib2.clone()).with_scan_dir(&scan_upstream, "another folder");
        let ufound = u.discover_existing();
        assert_eq!(ufound.len(), 1, "{ufound:?}");
        assert_eq!(ufound[0].server_exe, upstream_dir.join("strata.exe"));
        let err = u.import(&ufound[0], &crate::adapter::NoProgress).unwrap_err();
        assert!(matches!(err, Error::ImportConflict(_)), "{err:?}");
        assert_eq!(tree_digests(&q_build.root), q_before);
        assert_eq!(tree_digests(&q4_dir), q4_source_before);
        assert_eq!(tree_digests(&upstream_dir), up_before);
    }

    #[test]
    fn publishing_a_staged_strata_build_uses_the_destination_guard_for_both_shapes() {
        let t = tempfile::tempdir().unwrap();
        let real = Library::new(t.path().join("real-lib"));
        let real_scan = t.path().join("real-scan");
        std::fs::create_dir_all(&real_scan).unwrap();
        terminal_bundle(&real_scan.join("terminal"));
        upstream_folder_version(&real_scan.join("pkg"), "0.1.81");
        let ra = StrataAdapter::new(real.clone()).with_scan_dir(&real_scan, "a folder you added");
        let rfound = ra.discover_existing();
        assert_eq!(rfound.len(), 1, "{rfound:?}");
        let installed = ra.import(&rfound[0], &crate::adapter::NoProgress).unwrap();
        let real_before = tree_digests(&installed.root);

        // a q4-lite build staged in a temporary library cannot be published over the upstream winner
        let stage_q4 = Library::new(t.path().join("stage-q4"));
        let scan_q4 = t.path().join("q4-scan");
        std::fs::create_dir_all(&scan_q4).unwrap();
        terminal_bundle(&scan_q4.join("terminal"));
        let q4_dir = q4_lite_folder_at(&scan_q4.join("pkg"), "0.1.81");
        let q4_source_before = tree_digests(&q4_dir);
        let qa = StrataAdapter::new(stage_q4).with_scan_dir(&scan_q4, "another folder");
        let qfound = qa.discover_existing();
        assert_eq!(qfound.len(), 1, "{qfound:?}");
        let q_staged = qa.import(&qfound[0], &crate::adapter::NoProgress).unwrap();
        let q_staged_before = tree_digests(&q_staged.root);
        let err = publish_staged_build(&real, &q_staged, &qfound[0]).unwrap_err();
        assert!(matches!(err, Error::ImportConflict(_)), "{err:?}");
        assert_eq!(tree_digests(&installed.root), real_before, "the existing winner is untouched");
        assert_eq!(tree_digests(&q_staged.root), q_staged_before, "the refused staged folder is not moved or written");
        assert_eq!(tree_digests(&q4_dir), q4_source_before, "the candidate source is untouched");

        // a same-shape staged build reuses the existing winner unchanged
        let stage_up = Library::new(t.path().join("stage-up"));
        let up_scan = t.path().join("up-scan");
        std::fs::create_dir_all(&up_scan).unwrap();
        terminal_bundle(&up_scan.join("terminal"));
        upstream_folder_version(&up_scan.join("pkg"), "0.1.81");
        let ua = StrataAdapter::new(stage_up).with_scan_dir(&up_scan, "another folder");
        let ufound = ua.discover_existing();
        assert_eq!(ufound.len(), 1, "{ufound:?}");
        let u_staged = ua.import(&ufound[0], &crate::adapter::NoProgress).unwrap();
        let (winner, published) = publish_staged_build(&real, &u_staged, &ufound[0]).unwrap();
        assert!(!published, "the existing same-shape winner is not replaced");
        assert_eq!(winner.root, installed.root);
        assert_eq!(tree_digests(&installed.root), real_before);

        // and a fresh destination accepts a staged q4-lite build under the guard
        let fresh = Library::new(t.path().join("fresh-lib"));
        let stage_fresh = Library::new(t.path().join("stage-fresh"));
        let fresh_scan = t.path().join("fresh-scan");
        std::fs::create_dir_all(&fresh_scan).unwrap();
        terminal_bundle(&fresh_scan.join("terminal"));
        q4_lite_folder_at(&fresh_scan.join("pkg"), "0.1.82");
        let fa = StrataAdapter::new(stage_fresh).with_scan_dir(&fresh_scan, "another folder");
        let ffound = fa.discover_existing();
        assert_eq!(ffound.len(), 1, "{ffound:?}");
        let f_staged = fa.import(&ffound[0], &crate::adapter::NoProgress).unwrap();
        let (fresh_build, published) = publish_staged_build(&fresh, &f_staged, &ffound[0]).unwrap();
        assert!(published);
        assert_eq!(fresh_build.root, fresh.build_dir(EngineId::Strata, "0.1.82-cuda12"));
        assert!(fresh_build.server_exe.ends_with("strata-q4-lite.exe"));
        let json: Value = serde_json::from_slice(&std::fs::read(fresh_build.root.join("engine.json")).unwrap()).unwrap();
        assert_eq!(json["server_exe"], "strata-q4-lite.exe", "{json}");
    }

    #[test]
    fn an_upstream_strata_engine_folder_is_found_and_importable() {
        let t = tempfile::tempdir().unwrap();
        let scan = t.path().join("scan");
        std::fs::create_dir_all(&scan).unwrap();
        let dir = upstream_folder(&scan);
        // its control bundle beside it: terminal/ with serve/server.py + tools, docs/data/release.json, and a venv python
        let ctl = scan.join("Strata").join("terminal");
        std::fs::create_dir_all(ctl.join("serve")).unwrap();
        std::fs::create_dir_all(ctl.join("tools")).unwrap();
        std::fs::write(ctl.join("serve/server.py"), b"x").unwrap();
        std::fs::write(ctl.join("tools/strata_tokenizer.py"), b"x").unwrap();
        let rel_dir = scan.join("Strata").join("docs").join("data");
        std::fs::create_dir_all(&rel_dir).unwrap();
        std::fs::write(rel_dir.join("release.json"), br#"{"product_version":"0.1.56","control_version":"0.1.56"}"#).unwrap();
        let py = scan.join("venv").join("Scripts").join("python.exe");
        std::fs::create_dir_all(py.parent().unwrap()).unwrap();
        std::fs::write(&py, b"py").unwrap();
        let lib = Library::new(t.path().join("lib"));
        let a = StrataAdapter::new(lib.clone()).with_scan_dir(&scan, "a folder you added");
        let found = a.discover_existing();
        assert_eq!(found.len(), 1, "{found:?}");
        let f = &found[0];
        assert_eq!(f.version, "0.1.56");
        assert_eq!(f.backend, Backend::Cuda12);
        assert_eq!(f.root, dir);
        assert!(f.server_exe.ends_with("strata.exe"));
        assert!(f.recognition.as_deref().is_some_and(|r| r.contains("strata-engine (upstream)")), "{:?}", f.recognition);
        assert!(f.missing.is_empty(), "{:?}", f.missing);
        assert!(f.components.contains_key("control_dir") && f.components.contains_key("python"));
        // the hub receipt check still refuses it (this folder is not a q4-lite package) ...
        assert!(detect_engine(&dir).is_none());
        // ... and the upstream detector accepts it by its own manifest
        let info = detect_engine_upstream(&dir).unwrap();
        assert_eq!((info.version.as_str(), info.backend), ("0.1.56", Backend::Cuda12));
        // import records strata.exe as the server exe, with no gguf component
        let b = a.import(f, &crate::adapter::NoProgress).unwrap();
        assert!(b.server_exe.ends_with("strata.exe"));
        assert!(!b.components.contains_key("gguf_exe"));
        assert_eq!(b.build.version, "0.1.56");
    }

    fn manifest_for_platform(platform: &str, id: &str, variant: &str, archs: &[&str], files: &[(&str, u64, &str)]) -> String {
        let entries: Vec<String> = files.iter().map(|(p, size, sha)| format!(r#"{{"path":"{p}","sha256":"{sha}","bytes":{size}}}"#)).collect();
        let archs: Vec<String> = archs.iter().map(|a| format!("\"{a}\"")).collect();
        let entry = if platform.starts_with("windows") { "strata.exe" } else { "strata" };
        format!(
            r#"{{"schema_version":2,"id":"{id}","name":"{id}","version":"0.1.81","platform":"{platform}","backend":"hip","archs":[{}],"min_driver":{{}},"entrypoint":"{entry}","variant":"{variant}","files":[{}],"signature":{{"alg":"ed25519","key_id":"5d1bc23abbeffd0d","value":"AAAA"}}}}"#,
            archs.join(","),
            entries.join(",")
        )
    }

    fn linux_manifest(id: &str, variant: &str, archs: &[&str], files: &[(&str, u64, &str)]) -> String {
        manifest_for_platform("linux-x86_64", id, variant, archs, files)
    }

    /// A `strata-engine` package as the Strata app unpacks it on `platform` (Windows `.exe` names or Linux bare names).
    fn engine_folder_for_platform(dir: &Path, platform: &str) -> PathBuf {
        let windows = platform.starts_with("windows");
        let (strata, vision, hip) = if windows { ("strata.exe", "strata-vision.exe", "amdhip64.dll") } else { ("strata", "strata-vision", "libamdhip64.so.7") };
        std::fs::create_dir_all(dir).unwrap();
        let (s1, h1) = fixture_file(dir, strata, b"strata 0.1.81");
        let (s2, h2) = fixture_file(dir, vision, b"vision");
        let (s3, h3) = fixture_file(dir, hip, b"hip");
        let (s4, h4) = fixture_file(dir, "BUILD.json", br#"{"version":"0.1.81","variant":"rx7900","archs":["gfx1100","gfx1101","gfx1102"]}"#);
        let m = manifest_for_platform(platform, "strata-engine", "rx7900", &["gfx1100", "gfx1101", "gfx1102"], &[(strata, s1, &h1), (vision, s2, &h2), (hip, s3, &h3), ("BUILD.json", s4, &h4)]);
        std::fs::write(dir.join("engine-component.json"), m).unwrap();
        dir.to_path_buf()
    }

    /// A Linux `strata-engine` package as the Strata app unpacks it.
    fn linux_engine_folder_at(dir: &Path) -> PathBuf {
        engine_folder_for_platform(dir, "linux-x86_64")
    }

    /// A legacy dual-program q4_lite receipt folder for `platform`.
    fn q4_lite_folder_for_platform(dir: &Path, platform: &str, variant: &str, archs: &[&str]) -> PathBuf {
        let windows = platform.starts_with("windows");
        let (q4, main) = if windows { ("strata-q4-lite.exe", "strata.exe") } else { ("strata-q4-lite", "strata") };
        std::fs::create_dir_all(dir).unwrap();
        let (s1, h1) = fixture_file(dir, q4, b"q4 lite 0.1.81");
        let (s2, h2) = fixture_file(dir, main, b"strata 0.1.81 in q4");
        let build = format!(r#"{{"version":"0.1.81","variant":"{variant}","archs":[{}]}}"#, archs.iter().map(|a| format!("\"{a}\"")).collect::<Vec<_>>().join(","));
        let (s3, h3) = fixture_file(dir, "BUILD.json", build.as_bytes());
        let m = manifest_for_platform(platform, "strata-q4-lite", variant, archs, &[(q4, s1, &h1), (main, s2, &h2), ("BUILD.json", s3, &h3)]);
        std::fs::write(dir.join("engine-component.json"), m).unwrap();
        dir.to_path_buf()
    }

    #[test]
    fn a_linux_strata_app_engine_folder_is_found_and_importable() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("strata");
        let dir = linux_engine_folder_at(&data.join("components/engine/0.1.81-linux-x86_64-hip-rx7900"));
        let ctl = data.join("terminal").join("0.2.32");
        terminal_bundle(&ctl);
        let a = StrataAdapter::new(Library::new(t.path().join("lib"))).with_scan_dir(&data, "a folder you added");
        let (found, rejected) = a.discover_with_rejected();
        assert!(rejected.is_empty(), "{rejected:?}");
        assert_eq!(found.len(), 1, "{found:?}");
        let f = &found[0];
        assert_eq!(f.root, dir);
        assert_eq!((f.version.as_str(), f.backend), ("0.1.81", Backend::HipRdna3));
        assert_eq!(f.server_exe, dir.join("strata"));
        assert!(f.recognition.as_deref().is_some_and(|r| r.contains("strata-engine (upstream)")), "{:?}", f.recognition);
        assert!(f.missing.is_empty(), "{:?}", f.missing);
        let b = a.import(f, &crate::adapter::NoProgress).unwrap();
        assert!(b.server_exe.ends_with("strata"), "{}", b.server_exe.display());
        assert_eq!(b.build.backend, Backend::HipRdna3);
    }

    #[test]
    fn a_linux_q4_lite_package_is_recognised_by_its_receipt_and_halo_is_its_own_family() {
        let host = host_manifest_platform().expect("host platform");
        for (variant, archs, want) in [("rx7900", vec!["gfx1100", "gfx1101", "gfx1102"], Backend::HipRdna3), ("halo", vec!["gfx1151"], Backend::HipIgpu)] {
            // The host-platform receipt layout is found by the host detector and importable into the library on either PC.
            let t = tempfile::tempdir().unwrap();
            let dir = t.path().join(format!("0.1.76-{host}-hip-{variant}"));
            q4_lite_folder_for_platform(&dir, host, variant, &archs);
            let info = detect_engine(&dir).unwrap_or_else(|| panic!("{variant} is recognised"));
            assert_eq!(info.backend, want, "{variant}");
            assert_eq!(info.exe, platform_exe(host, "strata-q4-lite"));
            let a = StrataAdapter::new(Library::new(t.path().join("lib"))).with_scan_dir(&dir, "a folder you added");
            let found = a.discover_existing();
            assert_eq!(found.len(), 1, "{found:?}");
            assert_eq!(found[0].components["gguf_exe"], dir.join(platform_exe(host, "strata")));
            // The Linux HIP receipt shape (0.1.83-style, no min_runtime) is parsed by its explicit platform on every host:
            // Halo is its own family, not read as RDNA3; a host detector never accepts another platform's package.
            let t = tempfile::tempdir().unwrap();
            let linux_dir = t.path().join(format!("0.1.76-linux-x86_64-hip-{variant}"));
            q4_lite_folder_for_platform(&linux_dir, "linux-x86_64", variant, &archs);
            let linux = detect_engine_for_platform(&linux_dir, "linux-x86_64").unwrap_or_else(|p| panic!("{variant} linux package: {p}"));
            assert_eq!(linux.backend, want, "{variant}");
            assert_eq!(linux.exe, "strata-q4-lite");
            if host != "linux-x86_64" {
                let err = detect_engine_checked(&linux_dir).unwrap_err();
                assert!(err.reason.contains("platform"), "{}", err.reason);
            }
        }
    }

    fn linux_q4_lite_folder_at(dir: &Path) -> PathBuf {
        q4_lite_folder_for_platform(dir, "linux-x86_64", "rx7900", &["gfx1100", "gfx1101", "gfx1102"])
    }

    #[test]
    fn importing_the_other_strata_shape_over_a_build_is_refused_in_either_order() {
        let host = host_manifest_platform().expect("host platform");
        for q4_first in [false, true] {
            let t = tempfile::tempdir().unwrap();
            let data = t.path().join("strata");
            let generic_dir = engine_folder_for_platform(&data.join(format!("components/engine/0.1.81-{host}-generic")), host);
            let q4_dir = q4_lite_folder_for_platform(&data.join(format!("components/engine/0.1.81-{host}-q4-lite")), host, "rx7900", &["gfx1100", "gfx1101", "gfx1102"]);
            terminal_bundle(&data.join("terminal").join("0.2.32"));
            let a = StrataAdapter::new(Library::new(t.path().join("lib"))).with_scan_dir(&data, "a folder you added");
            let found = a.discover_existing();
            let generic = found.iter().find(|f| f.root == generic_dir).unwrap();
            let q4 = found.iter().find(|f| f.root == q4_dir).unwrap();
            assert_eq!((generic.version.as_str(), generic.backend), ("0.1.81", Backend::HipRdna3));
            assert_eq!((q4.version.as_str(), q4.backend), ("0.1.81", Backend::HipRdna3));
            let (first, second) = if q4_first { (q4, generic) } else { (generic, q4) };

            let kept = a.import(first, &crate::adapter::NoProgress).unwrap();
            let err = a.import(second, &crate::adapter::NoProgress).unwrap_err();
            assert!(matches!(err, Error::ImportConflict(_)), "{err:?}");
            let text = err.to_string();
            assert!(text.contains("already in the library") && text.contains("remove the existing build first"), "{text}");
            let installed = a.installed();
            assert_eq!(installed.len(), 1);
            assert_eq!(installed[0].server_exe, kept.server_exe);
            assert_eq!(installed[0].components, kept.components);
            assert_eq!(a.import(first, &crate::adapter::NoProgress).unwrap().server_exe, kept.server_exe);
        }
    }

    #[test]
    fn a_rejected_linux_folder_is_explained_without_windows_file_names() {
        let t = tempfile::tempdir().unwrap();
        let scan = t.path().join("scan");
        let dir = linux_engine_folder_at(&scan.join("0.1.81-linux-x86_64-hip-rx7900"));
        let len = std::fs::metadata(dir.join("strata")).unwrap().len() as usize;
        std::fs::write(dir.join("strata"), vec![b'x'; len]).unwrap();
        let a = StrataAdapter::new(Library::new(t.path().join("lib"))).with_scan_dir(&scan, "a folder you added");
        assert!(a.discover_existing().is_empty());
        let r = a.discover_rejected();
        assert_eq!(r.len(), 1, "{r:?}");
        assert!(r[0].reason.contains("strata") && r[0].reason.contains("SHA-256"), "{}", r[0].reason);
        assert!(!r[0].reason.contains(".exe"), "{}", r[0].reason);
        let only = t.path().join("only");
        std::fs::create_dir_all(&only).unwrap();
        let (s1, h1) = fixture_file(&only, "strata", b"\x7fELF strata");
        std::fs::write(only.join("engine-component.json"), linux_manifest("strata-q4-lite", "rx7900", &["gfx1100"], &[("strata", s1, &h1)])).unwrap();
        let reason = rejection_reason(&only, &only.join("strata"));
        assert!(reason.contains(&crate::platform::exe_file("strata-q4-lite")), "{reason}");
        if !cfg!(windows) {
            assert!(!reason.contains(".exe"), "{reason}");
        }
    }

    #[test]
    fn a_bare_linux_folder_is_recognised_by_its_cuda_runtime_so() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("bare");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("strata"), b"\x7fELF").unwrap();
        std::fs::write(dir.join("strata-vision"), b"\x7fELF").unwrap();
        std::fs::write(dir.join("BUILD.json"), br#"{"version":"0.1.56","backend":"cuda","cuda":"12.9"}"#).unwrap();
        assert!(detect_engine_bare(&dir).is_none());
        assert!(rejection_reason(&dir, &dir.join("strata")).contains("CUDA 12"));
        std::fs::create_dir(dir.join("libcudart.so.12")).unwrap();
        assert!(detect_engine_bare(&dir).is_none());
        std::fs::remove_dir(dir.join("libcudart.so.12")).unwrap();
        #[cfg(unix)]
        {
            let target = t.path().join("cuda").join("libcudart.so.12.9.79");
            std::os::unix::fs::symlink(&target, dir.join("libcudart.so.12")).unwrap();
            assert!(detect_engine_bare(&dir).is_none());
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(&target, b"\x7fELF").unwrap();
            assert_eq!(detect_engine_bare(&dir).unwrap().backend, Backend::Cuda12);
            std::fs::remove_file(dir.join("libcudart.so.12")).unwrap();
            assert!(detect_engine_bare(&dir).is_none());
        }
        std::fs::write(dir.join("libcudart.so.12.9.79"), b"\x7fELF").unwrap();
        let info = detect_engine_bare(&dir).unwrap();
        assert_eq!((info.backend, info.exe.as_str()), (Backend::Cuda12, "strata"));
    }

    /// A Terminal install as the official installer leaves it: the control bundle (the Terminal archive itself) under
    /// `terminal/<release>`, with its own `python/` interpreter and its `BUNDLE.json`.
    fn terminal_bundle(ctl: &Path) {
        std::fs::create_dir_all(ctl.join("serve")).unwrap();
        std::fs::create_dir_all(ctl.join("tools")).unwrap();
        std::fs::write(ctl.join("serve/server.py"), b"x").unwrap();
        std::fs::write(ctl.join("tools/strata_tokenizer.py"), b"x").unwrap();
        let py = crate::install::control_python(ctl);
        std::fs::create_dir_all(py.parent().unwrap()).unwrap();
        std::fs::write(&py, b"py").unwrap();
        std::fs::write(ctl.join("BUNDLE.json"), br#"{"schema_version":1,"component":"strata-control","version":"0.1.77"}"#).unwrap();
    }

    /// The layout the Strata app and the Terminal really make on disk: engines at `components/engine/<package>/`, the control
    /// bundle at `terminal/<release>/`. One folder added covers both, and the bundle's own Python is the interpreter recorded.
    #[test]
    fn a_terminal_install_is_found_with_its_control_bundle_and_its_own_python() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("Strata");
        let dir = upstream_folder_at(&data.join("components/engine/0.1.56-windows-x86_64-cuda-cuda12"));
        let ctl = data.join("terminal").join("0.2.29");
        terminal_bundle(&ctl);
        // a drive that cannot hold the installer's junction leaves no `terminal/current`; the release folder is found either way
        std::fs::create_dir_all(data.join("terminal/current")).unwrap();
        let a = StrataAdapter::new(Library::new(t.path().join("lib"))).with_scan_dir(&data, "a folder you added");
        let found = a.discover_existing();
        assert_eq!(found.len(), 1, "{found:?}");
        let f = &found[0];
        assert_eq!(f.root, dir);
        assert!(f.missing.is_empty(), "{:?}", f.missing);
        assert_eq!(f.components["control_dir"], ctl);
        assert_eq!(f.components["release_json"], ctl.join("BUNDLE.json"));
        assert_eq!(f.components["python"], crate::install::control_python(&ctl));
        // the build imports: the control server, its interpreter and its release file are all recorded
        let b = a.import(f, &crate::adapter::NoProgress).unwrap();
        assert_eq!(b.components["control_dir"], ctl);
        assert!(b.components["python"].is_file());
        assert!(b.server_exe.ends_with("strata.exe"));
    }

    #[test]
    fn the_terminal_current_link_is_the_control_folder_when_it_is_there() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("Strata");
        let current = data.join("terminal").join("current");
        terminal_bundle(&current);
        assert_eq!(control::discover_strata_control(&data, None), Some(current));
        assert_eq!(control::discover_strata_control(&t.path().join("nothing-here"), None), None);
    }

    /// Issue #124: a folder with a Strata-shaped executable that no layout accepts is listed with the concrete reason instead of
    /// being dropped in silence (the #61 expectation) — and is never offered as a build.
    #[test]
    fn a_folder_with_an_engine_executable_that_is_not_a_package_is_listed_with_its_reason() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("Strata");
        std::fs::create_dir_all(root.join("resources")).unwrap();
        std::fs::write(root.join("Strata.exe"), b"MZ app").unwrap();
        let a = StrataAdapter::new(Library::new(t.path().join("lib"))).with_scan_dir(&root, "a folder you added");
        assert!(a.discover_existing().is_empty());
        let r = a.discover_rejected();
        assert_eq!(r.len(), 1, "{r:?}");
        assert_eq!(r[0].root, root);
        assert_eq!(r[0].exe.as_deref(), Some(root.join("Strata.exe").as_path()));
        assert!(r[0].reason.contains("no engine-component.json") && r[0].reason.contains("BUILD.json"), "{}", r[0].reason);
    }

    #[test]
    fn a_partial_engine_package_is_listed_with_what_does_not_match_its_manifest() {
        let t = tempfile::tempdir().unwrap();
        let scan = t.path().join("scan");
        let dir = upstream_folder(&scan);
        // an interrupted download, or a file replaced after unpacking: the executable is not the one the manifest lists
        std::fs::write(dir.join("strata.exe"), b"short").unwrap();
        let a = StrataAdapter::new(Library::new(t.path().join("lib"))).with_scan_dir(&scan, "a folder you added");
        assert!(a.discover_existing().is_empty());
        let r = a.discover_rejected();
        assert_eq!(r.len(), 1, "{r:?}");
        assert!(r[0].reason.contains("strata.exe") && r[0].reason.contains("engine-component.json"), "{}", r[0].reason);
        assert!(r[0].reason.contains("size") || r[0].reason.contains("SHA-256"), "{}", r[0].reason);
    }

    /// The folder a person is most likely to add by mistake: the Terminal bundle (the control server), with no engine package.
    #[test]
    fn a_folder_with_only_the_control_server_names_where_the_engines_are() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("Strata");
        terminal_bundle(&data.join("terminal").join("0.2.29"));
        let a = StrataAdapter::new(Library::new(t.path().join("lib"))).with_scan_dir(&data, "a folder you added");
        assert!(a.discover_existing().is_empty());
        let r = a.discover_rejected();
        assert_eq!(r.len(), 1, "{r:?}");
        assert!(r[0].exe.is_none());
        assert!(r[0].reason.contains("no engine package") && r[0].reason.contains("engine packages in"), "{}", r[0].reason);
    }

    /// The first level of a real install of `Strata-0.2.29-windows-x64-setup.exe` (the reporter's `E:\AI\Strata\`), as the
    /// setup itself has it: `strata-desktop.exe`, `uninstall.exe`, and the `control\`, `harness\`, `host\` and `node\` folders.
    /// Read from the published release (sha256 `ee51b93d…`): `control\` is the strata-control 0.1.77 bundle (`serve\server.py`,
    /// `tools\`, its own `python\python.exe`, `BUNDLE.json`), `harness\` is a Node agent harness, `host\` is the web shell and
    /// engine host, `node\node.exe` is the Node runtime — and there is no `strata.exe`, no `engine-component.json`, no
    /// `BUILD.json` and no CUDA library anywhere in it, so the folder carries no engine package.
    fn desktop_install(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("strata-desktop.exe"), b"MZ desktop").unwrap();
        std::fs::write(dir.join("uninstall.exe"), b"MZ uninstall").unwrap();
        terminal_bundle(&dir.join("control"));
        std::fs::create_dir_all(dir.join("harness")).unwrap();
        std::fs::create_dir_all(dir.join("host")).unwrap();
        std::fs::create_dir_all(dir.join("node")).unwrap();
        std::fs::write(dir.join("harness/BUNDLE.json"), br#"{"component":"deepseek-harness","version":"0.2.1-alpha.3"}"#).unwrap();
        std::fs::write(dir.join("host/package.json"), br#"{"name":"strata","version":"0.2.29"}"#).unwrap();
        std::fs::write(dir.join("node/node.exe"), b"MZ node").unwrap();
    }

    /// Issue #124: the desktop app's own install folder holds no engine package, and it must be listed as "found, not usable yet"
    /// with that reason and the folder an engine package lives in — never silently absent. The `control\` folder is the bundle the
    /// app runs the engine through, so the reason can name it.
    #[test]
    fn the_strata_desktop_install_folder_is_listed_as_found_but_not_usable() {
        let t = tempfile::tempdir().unwrap();
        let install = t.path().join("Strata");
        desktop_install(&install);
        let a = StrataAdapter::new(Library::new(t.path().join("lib"))).with_scan_dir(&install, "a folder you added");
        assert!(a.discover_existing().is_empty(), "the desktop install carries no engine package");
        let r = a.discover_rejected();
        assert_eq!(r.len(), 1, "{r:?}");
        assert_eq!(r[0].root, install);
        assert_eq!(r[0].exe.as_deref(), Some(install.join("strata-desktop.exe").as_path()), "the desktop shell is what made the scan look");
        let reason = &r[0].reason;
        assert!(reason.contains("desktop app") && reason.contains("not an engine package"), "{reason}");
        assert!(reason.contains(&install.join("control").display().to_string()), "the control server the folder does carry is named: {reason}");
        assert!(reason.contains("engine packages in") && reason.contains("engine-component.json"), "where an engine package lives, and what one looks like: {reason}");
    }

    /// The same shell without its `control\` bundle (or before the app has written it) is still listed: a folder a person pointed
    /// Plinth at is never dropped without a sentence.
    #[test]
    fn a_desktop_install_without_its_control_bundle_is_still_listed() {
        let t = tempfile::tempdir().unwrap();
        let install = t.path().join("Strata");
        desktop_install(&install);
        std::fs::remove_dir_all(install.join("control")).unwrap();
        let a = StrataAdapter::new(Library::new(t.path().join("lib"))).with_scan_dir(&install, "a folder you added");
        assert!(a.discover_existing().is_empty());
        let r = a.discover_rejected();
        assert_eq!(r.len(), 1, "{r:?}");
        assert!(r[0].reason.contains("desktop app") && r[0].reason.contains("engine packages in"), "{}", r[0].reason);
    }

    /// Where the engine package really is inside such a tree (`<components>/engine/<version>-<platform>-<backend>/`, the layout the
    /// app installs), the scan finds it, and the control server recorded is the app's own `control\` bundle.
    #[test]
    fn an_engine_package_inside_the_desktop_install_is_found_with_the_apps_control_bundle() {
        let t = tempfile::tempdir().unwrap();
        let install = t.path().join("Strata");
        desktop_install(&install);
        let pkg = upstream_folder_at(&install.join("components/engine/0.1.56-windows-x86_64-cuda-cuda12"));
        let a = StrataAdapter::new(Library::new(t.path().join("lib"))).with_scan_dir(&install, "a folder you added");
        let found = a.discover_existing();
        assert_eq!(found.len(), 1, "{found:?}");
        let f = &found[0];
        assert_eq!(f.root, pkg);
        assert_eq!(f.components["control_dir"], install.join("control"));
        assert_eq!(f.components["python"], crate::install::control_python(&install.join("control")));
        assert_eq!(f.components["release_json"], install.join("control").join("BUNDLE.json"));
        assert!(f.missing.is_empty(), "{:?}", f.missing);
        // it imports like any other found engine, and records the app's control server, its interpreter and its release file
        let b = a.import(f, &crate::adapter::NoProgress).unwrap();
        assert!(b.server_exe.ends_with("strata.exe"));
        assert_eq!(b.components["control_dir"], install.join("control"));
        assert!(b.components["python"].is_file());
        assert_eq!(b.components["release_json"], install.join("control").join("BUNDLE.json"));
        let rejected = a.discover_rejected();
        assert!(rejected.iter().all(|r| r.root != install), "the folder that holds a package is not also called unusable: {rejected:?}");
    }

    #[test]
    fn a_tampered_upstream_manifest_file_is_not_recognised() {
        let t = tempfile::tempdir().unwrap();
        let scan = t.path().join("scan");
        std::fs::create_dir_all(&scan).unwrap();
        let dir = upstream_folder(&scan);
        std::fs::write(dir.join("strata.exe"), b"tampered").unwrap();
        assert!(detect_engine_upstream(&dir).is_none());
        let a = StrataAdapter::new(Library::new(t.path().join("lib"))).with_scan_dir(&scan, "a folder you added");
        assert!(a.discover_existing().is_empty());
    }

    #[test]
    fn a_bare_upstream_folder_without_a_manifest_is_found_and_says_what_is_missing() {
        let t = tempfile::tempdir().unwrap();
        let scan = t.path().join("scan");
        let dir = scan.join("engine");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("strata.exe"), b"exe").unwrap();
        std::fs::write(dir.join(crate::vision::READER_EXE), b"reader").unwrap();
        std::fs::write(dir.join("cudart64_12.dll"), b"dll").unwrap();
        std::fs::write(dir.join("BUILD.json"), br#"{"version":"0.1.56","cuda":"12.9","vision":"gpu-cuda12","archs":[60,75,89]}"#).unwrap();
        let a = StrataAdapter::new(Library::new(t.path().join("lib"))).with_scan_dir(&scan, "a folder you added");
        let found = a.discover_existing();
        assert_eq!(found.len(), 1, "{found:?}");
        let f = &found[0];
        assert_eq!((f.version.as_str(), f.backend), ("0.1.56", Backend::Cuda12));
        assert!(f.recognition.as_deref().is_some_and(|r| r.contains("no manifest")), "{:?}", f.recognition);
        // no control bundle in the fixture: the build is listed with the parts import still needs, not hidden
        assert!(!f.missing.is_empty() && f.missing.iter().any(|m| m.contains("control")));
        let err = a.import(f, &crate::adapter::NoProgress).unwrap_err();
        assert!(matches!(err, Error::ImportIncomplete(_)), "{err:?}");
        assert!(err.to_string().contains("was found, but not its"), "{err}");
    }

    // ---- pictures: the reader in the run config, the bare --vision, and what the plan says -----------------------------

    /// A two-part Qwen4 GGUF set whose file name says which build it is (the control server keeps pictures only for a name it
    /// knows). Tiny GGUF headers: no engine reads them.
    fn qwen4_set(dir: &Path, tag: &str) -> ModelFiles {
        let p1 = crate::qwen4_tests::gguf_with(dir, &format!("Qwen4-35B-A3B-{tag}-00001-of-00002.gguf"), &[], 1);
        crate::qwen4_tests::gguf_with(dir, &format!("Qwen4-35B-A3B-{tag}-00002-of-00002.gguf"), &[qwen4::PLE_TENSOR], 1);
        ModelFiles::from_gguf(&p1).unwrap()
    }

    fn projector_next_to(dir: &Path) -> PathBuf {
        let p = dir.join("mmproj-F16.gguf");
        std::fs::write(&p, crate::gguf::testutil::Builder::new().str("general.architecture", "clip").tensor("t").build()).unwrap();
        p
    }

    /// The fake Strata build of `qwen4_tests`, with the picture reader beside its executables.
    fn engine_with_reader(lib: &Library, scratch: &Path) -> InstalledBuild {
        let build = crate::qwen4_tests::strata_build(lib, scratch);
        std::fs::write(build.bin_dir.join(crate::vision::READER_EXE), b"reader").unwrap();
        build
    }

    /// A valid caps record for this build whose control self-test answered one fact, as a real start's record holds it. The key
    /// comes from the build as it is now (`record::read_valid` requires exactly that), so the answer is read, not asked again.
    fn record_control_fact(build: &InstalledBuild, state: crate::caps::Tri) {
        use crate::caps::record;
        let mut notes = Vec::new();
        let now = record::Now::of(build, &mut notes).expect("the fake build's exe is readable");
        let sha = now.sha256(build, &mut notes);
        let mut rec = record::Record::new(
            record::Key { exe_sha256: sha, exe_size: now.exe_size, exe_mtime_ns: now.exe_mtime_ns, control_digest: None },
            record::ControlRecord { state: "ran".into(), python: None, error: None, files: Vec::new() },
        );
        rec.observations.push(record::Observation {
            cap: crate::caps::Cap::GgufVisionNeedsFamilyName,
            state,
            evidence: crate::caps::Evidence::ControlSaid {
                function: "serve.qwen4_kind.extra_args".into(),
                input: "base args with a vision section; model_name = the family key vs an alias".into(),
                output: "--vision kept for the family key: true; kept for the alias: true".into(),
            },
            at: "2026-01-01T00:00:00.000Z".into(),
        });
        record::write(&build.root, &rec).expect("the record is written beside engine.json");
    }

    fn run_config(spec: &LaunchSpec) -> serde_json::Value {
        let f = spec.files.iter().find(|f| f.name == "strata-run.json").expect("the run config is in the launch");
        serde_json::from_str(&f.contents).unwrap()
    }

    fn args_of(cfg: &serde_json::Value) -> Vec<String> {
        cfg["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn the_vision_flag_is_bare_last_and_not_there_without_pictures() {
        let plain = gguf_args(Path::new("pk"), Path::new("t.gguf"), Some(Path::new("s2.gguf")), Path::new("prof.bin"), 1024, &gpu(0), &verified(), false, &[]);
        assert!(!plain.iter().any(|a| a == "--vision"), "{plain:?}");
        let on = gguf_args(Path::new("pk"), Path::new("t.gguf"), Some(Path::new("s2.gguf")), Path::new("prof.bin"), 1024, &gpu(0), &verified(), true, &[]);
        // the whole line is the one without pictures plus the bare flag at the very end: nothing else moved, and nothing follows it
        // (the control server's own removal of `--vision` eats the next token when it does not start with `--`)
        assert_eq!(on, [plain.clone(), vec!["--vision".to_string()]].concat());
        assert_eq!(on.iter().filter(|a| *a == "--vision").count(), 1, "a bare flag, never a value: {on:?}");
        assert_eq!(on.last().map(String::as_str), Some("--vision"));
    }

    // ---- pictures on the native pack route: the engine opens the pack's own picture file ----------------------------------

    fn native_build(version: &str, backend: Backend) -> InstalledBuild {
        InstalledBuild {
            build: BuildRef { engine: EngineId::Strata, version: version.into(), backend },
            root: PathBuf::from("e"),
            bin_dir: PathBuf::from("e"),
            server_exe: PathBuf::from("e/strata-q4-lite.exe"),
            mode: InstallMode::Downloaded,
            commit: None,
            components: std::collections::BTreeMap::new(),
        }
    }

    /// A native pack's file set: the pack, its PLE table (which `native_model` reads) and the four tokenizer files.
    fn native_pack_set(dir: &Path) -> ModelFiles {
        std::fs::create_dir_all(dir.join("tokenizer")).unwrap();
        let pack = dir.join("Qwen4-35B-A3B-Compact-abliterated.strata");
        std::fs::write(&pack, b"pack").unwrap();
        crate::qwen4_tests::gguf(&dir, qwen4::NATIVE_PLE.file_name(), true, 1);
        for p in qwen4::NATIVE_TOKENIZER.iter() {
            std::fs::write(dir.join("tokenizer").join(p.file_name()), format!("{} template", p.file_name())).unwrap();
        }
        crate::strata::native_model(&pack).unwrap()
    }

    #[test]
    fn the_native_route_names_the_pack_s_picture_file_as_a_value_and_never_a_bare_flag() {
        let plain = native_args(Path::new("p.strata"), Path::new("ple.gguf"), 1536, &device(0), &verified(), None, &[]);
        assert!(!plain.iter().any(|a| a == "--vision"), "{plain:?}");
        // the engine reads the file itself, so the flag takes the path (a bare `--vision` on strata-q4-lite only prints "note:
        // --vision (no file) is accepted and ignored") and it is not required to be last: a value follows it
        #[cfg(windows)]
        let file = Path::new("D:/m/Qwen4-35B-A3B-Vision.strata");
        #[cfg(not(windows))]
        let file = Path::new("/m/Qwen4-35B-A3B-Vision.strata");
        let on = native_args(Path::new("p.strata"), Path::new("ple.gguf"), 1536, &device(0), &verified(), Some(file), &[]);
        assert_eq!(on.len(), plain.len() + 2, "one flag and one value: {on:?}");
        assert_eq!(&on[on.len() - 2..], ["--vision", file.to_string_lossy().as_ref()]);
        assert_eq!(on.iter().filter(|a| *a == "--vision").count(), 1, "{on:?}");
        // an absolute path whatever it was given, because the engine is started in its own folder
        assert!(Path::new(on.last().unwrap()).is_absolute(), "{on:?}");
        let relative = native_args(Path::new("p.strata"), Path::new("ple.gguf"), 1536, &device(0), &verified(), Some(Path::new("Vision.strata")), &[]);
        assert!(Path::new(relative.last().unwrap()).is_absolute(), "{relative:?}");
    }

    use crate::caps::{Evidence, Fact, Tri};

    /// The three answers a build's own fact can be, as the plan receives them.
    fn said_yes() -> Fact {
        let line = "features vision=1 mtp=1 loop=1 parallel=1 serve=1 dflash2=1 version=0.1.77";
        Fact { state: Tri::Yes, evidence: Evidence::EngineSaid { probe: "strata-q4-lite.exe --features".into(), line: line.into() }, at: Some("2026-12-08T00:00:00.000Z".into()), declared: Vec::new() }
    }

    fn measured_no() -> Fact {
        let evidence = Evidence::Verified { exe_sha256: "50aa17af940a5825db019c0718a259eeee3c03649ffbf3e780f7177034dea03f".into(), note: "the pinned strata-q4-lite.exe for CUDA 13".into(), proof: "accepts --vision and reads nothing (PR #12 measurement)".into() };
        Fact { state: Tri::No, evidence, at: None, declared: Vec::new() }
    }

    fn not_known() -> Fact {
        Fact { state: Tri::Unknown, evidence: Evidence::None, at: None, declared: Vec::new() }
    }

    /// What the control's own code can answer about a pack: it keeps `--vision`, it drops it, or it could not be asked.
    fn control_said(state: Tri, output: &str) -> Fact {
        let evidence = Evidence::ControlSaid { function: "serve.qwen4_kind.extra_args".into(), input: "model_name qwen4-35b-a3b-compact, args --model <pack> --vision <file>".into(), output: output.into() };
        Fact { state, evidence, at: Some("2026-12-08T00:00:00.000Z".into()), declared: Vec::new() }
    }

    fn kept_yes() -> Fact {
        control_said(Tri::Yes, "--vision kept (model_name qwen4-35b-a3b-compact, the control sees engine 0.1.77)")
    }

    fn kept_no() -> Fact {
        control_said(Tri::No, "--vision dropped (model_name Qwen4-Mine, the control sees engine none)")
    }

    #[test]
    fn pictures_are_on_only_when_the_engine_reads_them_and_the_control_keeps_the_flag_and_each_side_is_named_when_it_says_no() {
        let t = tempfile::tempdir().unwrap();
        let m = native_pack_set(&t.path().join("model"));
        let companion = m.first().parent().unwrap().join(qwen4::NATIVE_VISION.file_name());
        std::fs::write(&companion, b"picture shard").unwrap();
        let build = native_build("0.1.77", Backend::Cuda13);

        // both say yes: on, and the sentence has both answers
        let on = native_vision_decision_of(&said_yes(), &|| kept_yes(), &build, &m);
        assert!(on.is_on(), "{on:?}");
        let s = on.sentence();
        assert!(s.contains("the engine said it") && s.contains("the control's own code said it") && s.contains("--vision kept"), "{s}");

        // the control says no (it does not know the pack, or sees no engine): off, and it is the control that is named
        let dropped = native_vision_decision_of(&said_yes(), &|| kept_no(), &build, &m);
        assert!(!dropped.is_on() && dropped.projector().is_none(), "{dropped:?}");
        let s = dropped.sentence();
        assert!(s.contains("the engine reads pictures, but this build's control server drops --vision for this pack") && s.contains("--vision dropped"), "{s}");

        // An unknown control may drop the argument, but Plinth still passes it.
        let unknown = native_vision_decision_of(&said_yes(), &|| control_said(Tri::Unknown, "the script gave no answer (exit 1)"), &build, &m);
        assert!(unknown.is_on() && unknown.sentence().contains("could not ask"), "{unknown:?}");
        let mut artifacts = std::collections::BTreeMap::new();
        control::check_vision_at_prepare(None, false, &unknown, &mut artifacts).expect("an unknown is not a refusal");
        assert!(artifacts.values().any(|p| p == &companion));
        let off = native_vision_decision_of(&measured_no(), &|| panic!("known negative"), &build, &m);
        assert!(!off.is_on());
        // and with no picture file there is nothing to ask the control about
        std::fs::remove_file(&companion).unwrap();
        let none = native_vision_decision_of(&said_yes(), &|| panic!("no file, no question"), &build, &m);
        assert!(!none.is_on() && none.sentence().contains("is needed for pictures"), "{}", none.sentence());
    }

    #[test]
    fn native_vision_depends_on_the_engine_and_companion_not_the_card_brand_or_version() {
        use crate::vision::VisionDecision;
        let t = tempfile::tempdir().unwrap();
        let m = native_pack_set(&t.path().join("model"));
        let companion = m.first().parent().unwrap().join(qwen4::NATIVE_VISION.file_name());
        std::fs::write(&companion, b"picture shard").unwrap();

        // a measured no for that exact exe: off, with the measurement as the reason and no version in it
        let old = native_vision_decision_of(&measured_no(), &|| kept_yes(), &native_build("0.1.74", Backend::Cuda13), &m);
        assert!(!old.is_on() && old.projector().is_none(), "{old:?}");
        let s = old.sentence();
        assert!(s.contains("does not read pictures") && s.contains("verified on this exact build") && s.contains("accepts --vision and reads nothing"), "{s}");
        assert!(!s.contains("0.1.74"), "the version is not the reason: {s}");

        // the engine said vision=1: on, on a build with any name, and the engine's own words are the reason
        for version in ["0.1.77", "0.1.74", "0.1.99"] {
            let on = native_vision_decision_of(&said_yes(), &|| kept_yes(), &native_build(version, Backend::Cuda13), &m);
            assert_eq!(on, VisionDecision::InEngine { file: companion.clone(), engine: version.into(), evidence: on_evidence(&on) }, "{version}");
            assert!(on.is_on() && on.reader().is_none(), "no separate reader program: {on:?}");
            let s = on.sentence();
            assert!(s.contains(&format!("engine {version} to read the pack's picture file")) && s.contains("the engine said it") && s.contains("--features: features vision=1"), "{s}");
        }

        let unknown = native_vision_decision_of(&not_known(), &|| kept_yes(), &native_build("0.1.77", Backend::Cuda13), &m);
        assert!(unknown.is_on() && unknown.sentence().contains("Plinth cannot tell"), "{unknown:?}");
        let amd = native_vision_decision_of(&said_yes(), &|| kept_yes(), &native_build("0.1.76", Backend::HipRdna3), &m);
        let s = amd.sentence();
        assert!(amd.is_on() && s.contains("23 tokens per second"), "{s}");
        assert!(native_vision_decision_of(&said_yes(), &|| kept_yes(), &native_build("0.1.77", Backend::Sycl), &m).is_on());
    }

    fn on_evidence(d: &crate::vision::VisionDecision) -> String {
        match d {
            crate::vision::VisionDecision::InEngine { evidence, .. } => evidence.clone(),
            other => panic!("{other:?}"),
        }
    }
    #[test]
    fn a_missing_picture_file_is_named_with_where_it_comes_from_and_pictures_stay_off() {
        let t = tempfile::tempdir().unwrap();
        let m = native_pack_set(&t.path().join("model"));
        let build = native_build("0.1.77", Backend::Cuda13);
        // nothing beside the pack: the plan names the file and the repository it comes from, and it does not promise a download
        let off = native_vision_decision_of(&said_yes(), &|| kept_yes(), &build, &m);
        assert!(!off.is_on());
        let s = off.sentence();
        assert!(s.contains(qwen4::NATIVE_VISION.file_name()) && s.contains("is needed for pictures"), "{s}");
        assert!(s.contains(qwen4::NATIVE_VISION_REPO) && s.contains(qwen4::NATIVE_VISION_REVISION), "where it comes from: {s}");
        assert!(s.contains("there is nothing for Plinth to download here"), "{s}");
        assert!(!s.contains("http") && !s.contains("download it"), "no invented download: {s}");
        // the pack is complete without it: the same start carries no --vision at all
        assert_eq!(
            native_args(&m.shards[0], &qwen4::native_ple(&m), 1536, &device(0), &verified(), off.projector(), &[]),
            native_args(&m.shards[0], &qwen4::native_ple(&m), 1536, &device(0), &verified(), None, &[]),
            "pictures off is the argument line without the flag"
        );
        // and the engine's own size and digest are pinned, so the file a person puts there is known
        assert_eq!(qwen4::NATIVE_VISION.size, 893_190_144);
        assert_eq!(qwen4::NATIVE_VISION.sha256, "950cf1924f70cc7022d77a8608e2530441c877c4668095571392ded39f2005b0");
        // a file with another name does not count as the companion
        std::fs::write(m.first().parent().unwrap().join("Vision.strata"), b"other").unwrap();
        assert!(qwen4::native_vision(&m).is_none(), "the shard's own name is what the engine reads");
    }

    #[test]
    fn the_plan_says_whether_pictures_are_on_and_who_reads_the_projector() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        engine_with_reader(&lib, t.path());
        let a = StrataAdapter::new(lib.clone());
        let dir = t.path().join("model");
        let m = qwen4_set(&dir, "UD-Q4_K_XL");

        // no projector: pictures are off, and the plan says what is missing
        let plan = a.plan(&m, &LaunchOptions::default()).unwrap();
        let off = plan.steps.iter().find(|s| s.starts_with("Images are off:")).unwrap_or_else(|| panic!("{:?}", plan.steps));
        assert!(off.contains("no vision projector"), "{off}");
        assert_eq!(plan.options.mmproj, Some(MmprojChoice::Off), "the plan pins \"no pictures\" as a decision");

        // one next to the model: on, read on the CPU by the reader in the engine folder
        let proj = projector_next_to(&dir);
        let plan = a.plan(&m, &LaunchOptions::default()).unwrap();
        let on = plan.steps.iter().find(|s| s.starts_with("Images are on:")).unwrap_or_else(|| panic!("{:?}", plan.steps));
        assert!(on.contains(crate::vision::READER_EXE) && on.contains("mmproj-F16.gguf") && on.contains("CPU") && on.contains("no video memory"), "{on}");
        assert_eq!(plan.options.mmproj, Some(MmprojChoice::File(proj.clone())), "the plan pins the file it showed");
        // no sentence sends the user to another engine, and none says this one cannot read images
        for s in plan.steps.iter().chain(plan.warnings.iter()) {
            assert!(!s.contains("llama.cpp") && !s.contains("does not take image input"), "{s}");
        }

        // turned off by the person: the plan says that, not that something is missing
        let off_plan = a.plan(&m, &LaunchOptions { mmproj: Some(MmprojChoice::Off), ..Default::default() }).unwrap();
        assert!(off_plan.steps.iter().any(|s| s.contains("Images are off: you turned images off")), "{:?}", off_plan.steps);

        let unknown = qwen4_set(&t.path().join("unknown"), "abliterated");
        projector_next_to(unknown.first().parent().unwrap());
        let plan = a.plan(&unknown, &LaunchOptions::default()).unwrap();
        assert!(plan.steps.iter().any(|s| s.starts_with("Images are on:")), "{:?}", plan.steps);
        assert!(plan.warnings.iter().any(|s| s.contains("may drop --vision")));

        // an engine folder with no reader: pictures are off with that reason, and the projector is still a locked input
        let _ = projector_next_to(&dir);
        std::fs::remove_file(engine_with_reader(&lib, t.path()).bin_dir.join(crate::vision::READER_EXE)).unwrap();
        let plan = a.plan(&m, &LaunchOptions::default()).unwrap();
        assert!(plan.steps.iter().any(|s| s.contains("no strata-vision.exe")), "{:?}", plan.steps);
    }

    /// A file whose name names none of the three builds the control knows is not turned text-only on the name alone: the
    /// build's own control says whether a usable `"vision"` section keeps `--vision` (0.1.75 and newer) or whether only the
    /// family name does (0.1.74.1). Issue #383: the constant "yes" turned pictures off on a control whose own code keeps them
    /// from the section Plinth writes, for every file outside those three names.
    #[test]
    fn an_unnamed_gguf_file_reads_pictures_when_its_builds_control_keeps_them_from_the_section() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let a = StrataAdapter::new(lib.clone());
        let dir = t.path().join("model");
        // the name of no build the control places: no family name can be written for it
        let m = qwen4_set(&dir, "abliterated-Q4_K_M");
        assert_eq!(qwen4::gguf_family_model_name(&m), None);
        let projector = projector_next_to(&dir);
        // the build and its converted folder first: `stamp_strata_gguf` writes the build's exe again, and a caps record made before
        // that would be stale (its key holds the exe's time), which would answer "not known" for a control this test says was read
        let build = engine_with_reader(&lib, t.path());
        crate::qwen4_tests::stamp_strata_gguf(&lib, t.path(), &m);

        // the control was read and keeps --vision for an alias and a usable section: pictures are on, and the plan pins the file
        record_control_fact(&build, crate::caps::Tri::No);
        let plan = a.plan(&m, &LaunchOptions::default()).unwrap();
        let on = plan.steps.iter().find(|s| s.starts_with("Images are on:")).unwrap_or_else(|| panic!("{:?}", plan.steps));
        assert!(on.contains("CPU") && on.contains("mmproj-F16.gguf"), "{on}");
        assert_eq!(plan.options.mmproj, Some(MmprojChoice::File(projector.clone())));
        assert!(!caps_shim::gguf_vision_needs_family_name(&lib, &build), "the recorded answer is read, not asked again");
        // the launch writes the section, and no family name (there is none to write)
        let plan = a.resolve_inputs(plan, &crate::adapter::NoProgress).unwrap();
        let prepared = a.prepare(&plan, &crate::adapter::NoProgress).unwrap();
        let spec = a.launch_spec(&prepared, &a.presets().remove(0), &HardwareFacts::default());
        let cfg = run_config(&spec);
        assert!(cfg["vision"]["mmproj"].as_str().is_some_and(|p| PathBuf::from(p) == projector), "{cfg}");
        assert_eq!(cfg["model_name"], m.name, "no family name is invented for a file outside the three the control knows");
        assert_eq!(args_of(&cfg).last().map(String::as_str), Some("--vision"), "the bare flag is still last");
        assert!(a.launch_notes(&prepared, &HardwareFacts::default()).iter().any(|n| n.contains("Images are on")), "the launch notes say so");

        // Only a control known to drop the flag needs a family name.
        {
            let state = crate::caps::Tri::Yes;
            record_control_fact(&build, state);
            let plan = a.plan(&m, &LaunchOptions::default()).unwrap();
            assert!(
                plan.steps.iter().any(|s| s.starts_with("Images are off:") && s.contains("does not say which build")),
                "{state:?}: {:?}",
                plan.steps
            );
            assert_eq!(plan.options.mmproj, Some(MmprojChoice::Off), "{state:?}: the plan pins the text-only start it described");
            let plan = a.resolve_inputs(plan, &crate::adapter::NoProgress).unwrap();
            let prepared = a.prepare(&plan, &crate::adapter::NoProgress).expect("a text-only start is not refused");
            let spec = a.launch_spec(&prepared, &a.presets().remove(0), &HardwareFacts::default());
            let cfg = run_config(&spec);
            assert!(cfg.get("vision").is_none(), "{state:?}: {cfg}");
            assert!(!args_of(&cfg).iter().any(|a| a == "--vision"), "{state:?}");
        }
    }

    #[test]
    fn the_run_config_carries_the_reader_the_family_name_and_the_alias_and_loses_it_when_a_file_is_gone() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        engine_with_reader(&lib, t.path());
        let dir = t.path().join("model");
        let m = qwen4_set(&dir, "UD-Q4_K_XL");
        let projector = projector_next_to(&dir);
        let (_plan, prepared, spec) = crate::qwen4_tests::plan_prepare_and_launch_with(&lib, t.path(), &m).unwrap();
        let cfg = run_config(&spec);
        // the name the control server derives the build from (without it, it silently strips --vision), and Plinth's alias
        assert_eq!(cfg["model_name"], "qwen4-35b-a3b-ud-q4_k_xl");
        assert_eq!(cfg["aliases"], serde_json::json!([m.name.clone()]));
        // the reader's section: the three keys it dereferences, the CPU encoder, the image limit, and the trunk as its model
        let v = &cfg["vision"];
        assert!(v["exe"].as_str().unwrap().ends_with(crate::vision::READER_EXE), "{v}");
        assert_eq!(PathBuf::from(v["mmproj"].as_str().unwrap()), projector);
        assert!(PathBuf::from(v["model"].as_str().unwrap()).ends_with("trunk40.gguf"), "{v}");
        assert_eq!((v["gpu"].as_bool(), v["max_tokens"].as_u64(), v["threads"].as_u64()), (Some(false), Some(300), Some(u64::from(crate::hardware::physical_cores()))));
        // the engine's own arguments end with the bare flag, and it is the only change
        let args = args_of(&cfg);
        assert_eq!(args.last().map(String::as_str), Some("--vision"), "{args:?}");
        assert_eq!(args.iter().filter(|a| *a == "--vision").count(), 1, "{args:?}");
        // the report says pictures are on
        let a = StrataAdapter::new(lib.clone());
        assert!(a.launch_notes(&prepared, &HardwareFacts::default()).iter().any(|n| n.contains("Images are on") && n.contains("CPU")), "the launch notes say who reads them");

        // removed between the prepare and the launch: no section, no flag, no family name, and the report says why (a run config that
        // names a file the control server cannot open ends the whole start)
        std::fs::remove_file(&projector).unwrap();
        let preset = a.presets().remove(0);
        let cfg = run_config(&a.launch_spec(&prepared, &preset, &HardwareFacts::default()));
        assert!(cfg.get("vision").is_none(), "{cfg}");
        assert_eq!(cfg["model_name"], m.name);
        assert!(!args_of(&cfg).iter().any(|a| a == "--vision"));
        assert!(a.launch_notes(&prepared, &HardwareFacts::default()).iter().any(|n| n.contains("Images are off for this start")), "the report says why");

        // the same model with pictures turned off by the person: no section and no flag from the start
        projector_next_to(&dir);
        let off = LaunchOptions { mmproj: Some(MmprojChoice::Off), ..Default::default() };
        let plan = a.resolve_inputs(a.plan(&m, &off).unwrap(), &crate::adapter::NoProgress).unwrap();
        let prepared = a.prepare(&plan, &crate::adapter::NoProgress).unwrap();
        let cfg = run_config(&a.launch_spec(&prepared, &preset, &HardwareFacts::default()));
        assert!(cfg.get("vision").is_none() && !args_of(&cfg).iter().any(|a| a == "--vision"), "{cfg}");
        assert_eq!(cfg["model_name"], m.name);
    }

    #[test]
    fn a_projector_that_disappears_before_the_prepare_refuses_the_start_instead_of_running_text_only() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        engine_with_reader(&lib, t.path());
        let dir = t.path().join("model");
        let m = qwen4_set(&dir, "UD-Q4_K_XL");
        let projector = projector_next_to(&dir);
        crate::qwen4_tests::stamp_strata_gguf(&lib, t.path(), &m);
        let a = StrataAdapter::new(lib.clone());
        // the plan the person approves shows pictures and pins the file it showed; it is resolved (its files by content) like any plan
        let plan = a.plan(&m, &LaunchOptions::default()).unwrap();
        assert!(plan.steps.iter().any(|s| s.starts_with("Images are on")), "{:?}", plan.steps);
        assert_eq!(plan.options.mmproj, Some(MmprojChoice::File(projector.clone())));
        let plan = a.resolve_inputs(plan, &crate::adapter::NoProgress).unwrap();
        // then the projector is gone: the start is refused and says so, instead of a text-only start nobody approved
        std::fs::remove_file(&projector).unwrap();
        let e = a.prepare(&plan, &crate::adapter::NoProgress).unwrap_err().to_string();
        assert!(e.contains("was there when the plan was made") && e.contains("text only"), "{e}");
        assert!(e.contains("mmproj-F16.gguf"), "the sentence names the file: {e}");
    }

    /// Issue #282: an explicit "off" on a native pack reaches the execution layer — the start carries no `--vision` at
    /// all — while automatic and "on" keep the route's own decision.
    #[test]
    fn an_explicit_off_on_a_native_pack_reaches_the_start_and_the_argument_line() {
        let t = tempfile::tempdir().unwrap();
        let m = native_pack_set(&t.path().join("model"));
        let companion = m.first().parent().unwrap().join(qwen4::NATIVE_VISION.file_name());
        std::fs::write(&companion, b"picture shard").unwrap();
        let build = native_build("0.1.77", Backend::Cuda13);

        // the person's own choice is what the pairing carries
        assert_eq!(native_pairing(Some(&MmprojChoice::Off)).source, crate::vision::VisionSource::Off);
        assert_eq!(native_pairing(None).source, crate::vision::VisionSource::None);
        assert_eq!(native_pairing(Some(&MmprojChoice::File(PathBuf::from("mmproj-F16.gguf")))).source, crate::vision::VisionSource::None);

        // off: the decision is off, and the start's argument line is the one without the flag
        let off = vision_decision_for(&m, &build, &native_pairing(Some(&MmprojChoice::Off)));
        assert!(!off.is_on() && off.projector().is_none(), "{off:?}");
        assert!(off.sentence().contains("you turned pictures off"), "{}", off.sentence());
        let mut artifacts = std::collections::BTreeMap::new();
        control::check_vision_at_prepare(None, caps_shim::vision_section_fatal(&build.build), &off, &mut artifacts).expect("off is not a refusal");
        assert!(artifacts.is_empty(), "nothing is pinned for a start without pictures: {artifacts:?}");
        assert_eq!(
            native_args(&m.shards[0], &qwen4::native_ple(&m), 1536, &device(0), &verified(), off.projector(), &[]),
            native_args(&m.shards[0], &qwen4::native_ple(&m), 1536, &device(0), &verified(), None, &[]),
            "pictures off is the argument line without --vision"
        );

        // automatic and an explicit file: the route's own decision, unchanged
        for pairing in [native_pairing(None), native_pairing(Some(&MmprojChoice::File(PathBuf::from("mmproj-F16.gguf"))))] {
            let on = vision_decision_for(&m, &build, &pairing);
            assert!(on.is_on(), "{pairing:?}: {on:?}");
            assert_eq!(on.projector(), Some(companion.as_path()));
        }
    }

    /// [`vision_decision`] with the facts a test already holds (the library is not read here). The "off" rule is the
    /// same one the real path uses, so the test cannot pass against a copy of it.
    fn vision_decision_for(model: &ModelFiles, build: &InstalledBuild, pairing: &crate::vision::Vision) -> crate::vision::VisionDecision {
        if qwen4::is_strata_native(model.first()) {
            return native_off_decision(pairing).unwrap_or_else(|| native_vision_decision_of(&said_yes(), &|| kept_yes(), build, model));
        }
        crate::vision::reader_decision(pairing, None, None, false)
    }

    fn unified_fixture(dir: &Path, platform: &str, version: &str, min_runtime: Option<&str>) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let exe_name = if platform.starts_with("windows") { "strata.exe" } else { "strata" };
        let (exe_size, exe_sha) = fixture_file(dir, exe_name, b"unified strata fixture");
        let (vis_size, vis_sha) = fixture_file(dir, if platform.starts_with("windows") { "strata-vision.exe" } else { "strata-vision" }, b"vision fixture");
        let build_text = format!(r#"{{"version":"{version}","commit":"fixture","backend":"hip","variant":"rx9070","archs":["gfx1200"]}}"#);
        let (build_size, build_sha) = fixture_file(dir, "BUILD.json", build_text.as_bytes());
        let mut manifest = serde_json::json!({
            "schema_version": 2, "id": "strata-q4-lite", "name": "strata-q4-lite", "version": version,
            "platform": platform, "backend": "hip", "variant": "rx9070", "archs": ["gfx1200"],
            "build_id": "fixture-unified", "entrypoint": exe_name, "shape": "q4_lite",
            "features": ["strata_on_main"], "min_runtime": min_runtime,
            "files": [
                {"path": exe_name, "bytes": exe_size, "sha256": exe_sha},
                {"path": if platform.starts_with("windows") { "strata-vision.exe" } else { "strata-vision" }, "bytes": vis_size, "sha256": vis_sha},
                {"path": "BUILD.json", "bytes": build_size, "sha256": build_sha},
            ],
            "signature": {"alg": "ed25519", "key_id": "fixture", "value": "AAAA"}
        });
        if min_runtime.is_none() {
            manifest.as_object_mut().unwrap().remove("min_runtime");
        }
        std::fs::write(dir.join("engine-component.json"), serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
        dir.to_path_buf()
    }

    #[test]
    fn a_unified_q4_lite_manifest_is_checked_for_platform_entrypoint_layout_and_files() {
        let t = tempfile::tempdir().unwrap();
        // The platform parser accepts both official platform spellings and names that platform's entrypoint.
        for (platform, other, exe) in [("linux-x86_64", "windows-x86_64", "strata"), ("windows-x86_64", "linux-x86_64", "strata.exe")] {
            let dir = unified_fixture(&t.path().join(platform), platform, "0.1.84", Some("0.1.84"));
            let info = detect_engine_for_platform(&dir, platform).expect("unified layout is accepted by its platform parser");
            assert_eq!((info.version.as_str(), info.exe.as_str(), info.gguf_exe.as_deref(), info.shape, info.min_runtime.as_deref()), ("0.1.84", exe, Some(exe), StrataPackageShape::Q4Lite, Some("0.1.84")));
            let wrong = detect_engine_for_platform(&dir, other).unwrap_err();
            assert_eq!(wrong.kind, EngineProblemKind::Validation);
            assert!(wrong.reason.contains("platform") && wrong.reason.contains(platform), "{}", wrong.reason);
        }

        let host = host_manifest_platform().expect("host platform");
        let exe = platform_exe(host, "strata");
        let vision = platform_exe(host, "strata-vision");
        let legacy = platform_exe(host, "strata-q4-lite");
        let win = unified_fixture(&t.path().join("host"), host, "0.1.84", Some("0.1.84"));
        let info = detect_engine_checked(&win).expect("host unified layout is accepted");
        assert_eq!((info.exe.as_str(), info.gguf_exe.as_deref(), info.shape), (exe.as_str(), Some(exe.as_str()), StrataPackageShape::Q4Lite));
        // a manifest that omits strata_on_main is a layout refusal, not a file check failure; it names the legacy program too
        let mut m: Value = serde_json::from_slice(&std::fs::read(win.join("engine-component.json")).unwrap()).unwrap();
        m["features"] = serde_json::json!([]);
        std::fs::write(win.join("engine-component.json"), serde_json::to_vec_pretty(&m).unwrap()).unwrap();
        let layout = detect_engine_checked(&win).unwrap_err();
        assert_eq!(layout.kind, EngineProblemKind::Layout);
        assert!(layout.reason.contains("layout") && layout.reason.contains("strata_on_main") && layout.reason.contains(&legacy), "{}", layout.reason);
        // restore features, then check entrypoint mismatch and missing file are validation refusals
        m["features"] = serde_json::json!(["strata_on_main"]);
        m["entrypoint"] = serde_json::json!(vision);
        std::fs::write(win.join("engine-component.json"), serde_json::to_vec_pretty(&m).unwrap()).unwrap();
        let bad_entry = detect_engine_checked(&win).unwrap_err();
        assert_eq!(bad_entry.kind, EngineProblemKind::Validation);
        assert!(bad_entry.reason.contains("entrypoint") && bad_entry.reason.contains(&vision), "{}", bad_entry.reason);
        m["entrypoint"] = serde_json::json!(exe);
        m["files"][1]["path"] = serde_json::json!("../outside");
        std::fs::write(win.join("engine-component.json"), serde_json::to_vec_pretty(&m).unwrap()).unwrap();
        let unsafe_path = detect_engine_checked(&win).unwrap_err();
        assert_eq!(unsafe_path.kind, EngineProblemKind::Validation);
        assert!(unsafe_path.reason.contains("unsafe path"), "{}", unsafe_path.reason);
    }

    #[test]
    fn min_runtime_uses_the_declared_control_floor_without_a_hard_coded_version() {
        assert!(check_control_requirement("0.1.81", Some("0.1.81"), "engine").is_ok());
        assert!(check_control_requirement("0.1.81", Some("0.1.84"), "engine").is_ok());
        let low = check_control_requirement("0.1.84", Some("0.1.83"), "Strata engine 0.1.84").unwrap_err();
        assert!(low.contains("Control 0.1.84") && low.contains("0.1.83"), "{low}");
        assert!(check_control_requirement("0.1.84", None, "engine").unwrap_err().contains("cannot be read"));
        assert!(check_control_requirement("not-a-version", Some("0.1.84"), "engine").is_err());
        // the manifest field is parsed as declared per package, not replaced with a constant
        let t = tempfile::tempdir().unwrap();
        let host = host_manifest_platform().expect("host platform");
        let dir = unified_fixture(&t.path().join("pkg"), host, "0.1.84", Some("0.1.81"));
        assert_eq!(detect_engine_checked(&dir).unwrap().min_runtime.as_deref(), Some("0.1.81"));
    }

    #[test]
    fn logical_shape_comes_from_the_manifest_and_drives_conflict_and_verification() {
        let t = tempfile::tempdir().unwrap();
        let host = host_manifest_platform().expect("host platform");
        let host_exe = platform_exe(host, "strata");
        let host_q4 = platform_exe(host, "strata-q4-lite");
        let unified = unified_fixture(&t.path().join("unified"), host, "0.1.81", Some("0.1.81"));
        let main = upstream_folder_version(&t.path().join("main"), "0.1.81");
        let legacy = q4_lite_folder_at(&t.path().join("legacy"), "0.1.81");
        assert_eq!(package_shape_of(&unified, &unified.join(&host_exe)), StrataPackageShape::Q4Lite);
        assert_eq!(package_shape_of(&main, &main.join("strata.exe")), StrataPackageShape::StrataEngine);
        assert_eq!(package_shape_of(&legacy, &legacy.join("strata-q4-lite.exe")), StrataPackageShape::Q4Lite);
        let err = package_shape_conflict("0.1.81", "cuda12", &unified, &unified.join(&host_exe), &main, &main.join("strata.exe")).expect("unified q4_lite still conflicts with the main package");
        assert!(matches!(err, Error::ImportConflict(_)) && err.to_string().contains("q4-lite") && err.to_string().contains("strata-engine"), "{err}");
        assert!(package_shape_conflict("0.1.81", "cuda12", &unified, &unified.join(&host_exe), &legacy, &legacy.join("strata-q4-lite.exe")).is_none(), "old and unified q4_lite are the same logical shape");

        // a build record whose Control is older than the manifest's min_runtime is refused before a plan or start;
        // once the actual Control satisfies it, verification passes; a record naming another executable is refused.
        let lib = Library::new(t.path().join("lib"));
        let root = lib.build_dir(EngineId::Strata, "0.1.81-hip_rdna4");
        std::fs::create_dir_all(&root).unwrap();
        for (rel, bytes) in std::fs::read_dir(&unified).unwrap().flatten().map(|e| (e.file_name(), std::fs::read(e.path()).unwrap())) {
            fixture_file(&root, &rel.to_string_lossy(), &bytes);
        }
        let ctl = t.path().join("ctl");
        std::fs::create_dir_all(&ctl).unwrap();
        std::fs::write(ctl.join("BUNDLE.json"), br#"{"schema_version":1,"component":"strata-control","version":"0.1.80"}"#).unwrap();
        let meta = BuildMeta {
            build: BuildRef { engine: EngineId::Strata, version: "0.1.81".into(), backend: Backend::HipRdna4 },
            commit: Some("fixture".into()),
            server_exe_rel: PathBuf::from(&host_exe),
            linked_components: vec![("gguf_exe".into(), PathBuf::from(&host_exe))],
            external_components: vec![],
            library_components: vec![("release_json".into(), PathBuf::from("unused"))],
            imported_from: PathBuf::new(),
        };
        engine_build::write_engine_json(&root, &meta, InstallMode::Downloaded, false).unwrap();
        let mut build = engine_build::installed_from(&root).unwrap();
        build.components.insert("release_json".into(), ctl.join("BUNDLE.json"));
        let old_ctl = verify_build_requirement(&build).unwrap_err().to_string();
        assert!(old_ctl.contains("Control 0.1.81") && old_ctl.contains("0.1.80"), "{old_ctl}");
        std::fs::write(ctl.join("BUNDLE.json"), br#"{"schema_version":1,"component":"strata-control","version":"0.1.81"}"#).unwrap();
        verify_build_requirement(&build).expect("matching actual Control passes");
        fixture_file(&root, &host_q4, b"leftover not used");
        build.server_exe = root.join(&host_q4);
        let wrong_entry = verify_build_requirement(&build).unwrap_err().to_string();
        assert!(wrong_entry.contains("entrypoint") && wrong_entry.contains(&host_exe), "{wrong_entry}");
    }

    #[test]
    fn explicit_build_selection_still_wins_over_the_newest_installed_build() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        for (version, exe) in [("0.1.83", "strata-q4-lite.exe"), ("0.1.84", "strata.exe")] {
            let root = lib.build_dir(EngineId::Strata, &format!("{version}-hip_rdna4"));
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(root.join(exe), b"exe").unwrap();
            let meta = BuildMeta {
                build: BuildRef { engine: EngineId::Strata, version: version.into(), backend: Backend::HipRdna4 },
                commit: None,
                server_exe_rel: PathBuf::from(exe),
                linked_components: vec![],
                external_components: vec![],
                library_components: vec![],
                imported_from: PathBuf::new(),
            };
            engine_build::write_engine_json(&root, &meta, InstallMode::Downloaded, false).unwrap();
            if version == "0.1.84" {
                crate::active::write(&lib, EngineId::Strata, "0.1.84-hip_rdna4", Some("0.1.83-hip_rdna4"), "fixture").unwrap();
            }
        }
        let a = StrataAdapter::new(lib);
        let default = a.pick_build(&LaunchOptions::default()).unwrap();
        assert_eq!(default.build.version, "0.1.84");
        let explicit = a.pick_build(&LaunchOptions { build: Some(BuildRef { engine: EngineId::Strata, version: "0.1.83".into(), backend: Backend::HipRdna4 }), ..Default::default() }).unwrap();
        assert_eq!((explicit.build.version.as_str(), explicit.server_exe.file_name().unwrap().to_str().unwrap()), ("0.1.83", "strata-q4-lite.exe"));
    }
}
