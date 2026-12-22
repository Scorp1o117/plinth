//! NInfer: a locally supplied native `.ninfer` engine, used in place.
//!
//! NInfer is not downloaded or converted by Plinth. The adapter recognises an existing
//! `ninfer-serve` build (for example `ninfer-serve-120a.exe`, `ninfer-serve-89.exe` or a
//! locally compiled `ninfer-serve.exe`), records it in the library by reference (only
//! `engine.json`, no copy and no hardlinks), and launches the executable in place with a
//! `.ninfer` model. Its own DLLs beside the executable are reused as they are; nothing from
//! another engine is needed.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::adapter::{EngineAdapter, Progress, SideInputs};
use crate::engine_build::{installed_builds, lock_destination, write_referenced, BuildMeta, LinkItem};
use crate::error::{Error, IoContext, Result};
use crate::gguf::GgufFacts;
use crate::hardware::{Devices, GpuSet, GpuVendor, HardwareFacts};
use crate::library::Library;
use crate::supervisor::free_port;
use crate::types::*;

mod discovery;
#[cfg(test)]
pub(crate) use discovery::remember_for_test;
pub use discovery::{discover_for_build, known_for_build, Capabilities};

const EXE_STEM: &str = "ninfer-serve";

/// The pieces of a NInfer executable name. Official architecture builds carry a suffix such as
/// `120a`; a locally compiled executable is usually just `ninfer-serve.exe`. There is no version
/// resource in the executable, so the name is the only build identity Plinth can read without
/// running it. The architecture is kept separate from the build label so callers can tell a
/// known GPU target from an arbitrary suffix.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ExeName {
    version: String,
    arch: Option<&'static str>,
    arch_label: Option<&'static str>,
}

/// Parses `ninfer-serve-120a.exe`, `ninfer-serve-86.exe`, `ninfer-serve-89.exe`,
/// `ninfer-serve.exe` and variants such as `ninfer-serve-120a-fast.exe`. Backup copies and
/// unrelated executables return `None`.
fn parse_exe_name(file_name: &str) -> Option<ExeName> {
    let lower = file_name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe")?;
    if stem != EXE_STEM
        && !stem.starts_with(&format!("{EXE_STEM}-"))
        && !stem.starts_with(&format!("{EXE_STEM}_"))
    {
        return None;
    }
    let backup_markers = ["orig", ".bak", "-bak", "_bak", "backup", ".tmp", "-tmp", "_tmp", "-old", "_old"];
    if backup_markers.iter().any(|marker| lower.contains(marker)) {
        return None;
    }
    let suffix = stem
        .strip_prefix(EXE_STEM)
        .unwrap_or("")
        .trim_matches(|c| c == '-' || c == '_');
    if suffix.is_empty() {
        return Some(ExeName { version: "local".into(), arch: None, arch_label: None });
    }
    let arch = suffix
        .split(|c| c == '-' || c == '_')
        .find_map(|token| match token {
            "86" | "sm86" => Some(("86", "sm_86")),
            "89" | "sm89" => Some(("89", "sm_89")),
            "120a" | "sm120a" => Some(("120a", "sm_120a")),
            _ => None,
        });
    Some(ExeName {
        version: suffix.to_string(),
        arch: arch.map(|(arch, _)| arch),
        arch_label: arch.map(|(_, label)| label),
    })
}

pub struct NinferAdapter {
    library: Library,
    scan_dirs: Vec<(PathBuf, String)>,
}

impl NinferAdapter {
    pub fn new(library: Library) -> Self {
        let mut a = Self { library, scan_dirs: Vec::new() };
        // An explicit override for scripts and tests. The desktop adds its configured scan
        // folders through `with_scan_dir`; no machine-specific path is baked in.
        if let Some(v) = std::env::var_os("PLINTH_NINFER_DIR") {
            for d in std::env::split_paths(&v) {
                a = a.with_scan_dir(d, "PLINTH_NINFER_DIR");
            }
        }
        a
    }

    pub fn library(&self) -> &Library {
        &self.library
    }

    pub fn with_scan_dir(mut self, dir: PathBuf, origin: impl Into<String>) -> Self {
        let origin = origin.into();
        // Registration happens later, with the engine folder as its cwd. Keep the caller's
        // meaning of a relative --scan path instead of reinterpretating it at launch time.
        let dir = if dir.is_absolute() { dir } else { std::env::current_dir().map(|cwd| cwd.join(&dir)).unwrap_or(dir) };
        if !self.scan_dirs.iter().any(|(d, _)| d == &dir) {
            self.scan_dirs.push((dir, origin));
        }
        self
    }

    fn search_roots(&self) -> Vec<(PathBuf, String)> {
        let mut roots = self.scan_dirs.clone();
        let lib_engines = self.library.engines_dir(EngineId::Ninfer);
        if lib_engines.is_dir() {
            // Builds already recorded in the library are listed by installed(); do not list
            // them a second time as "found outside".
            return roots;
        }
        // Keep order stable for tests and the UI.
        roots.sort_by(|a, b| a.0.cmp(&b.0));
        roots.dedup_by(|a, b| a.0 == b.0);
        roots
    }

    fn scan(&self) -> Vec<FoundBuild> {
        let mut out = Vec::new();
        for (root, origin) in self.search_roots() {
            if !root.is_dir() {
                continue;
            }
            for exe in find_ninfer_exes(&root, 4) {
                if let Some(f) = found_from_exe(&exe, &origin) {
                    if !out.iter().any(|b: &FoundBuild| same_exe(&b.server_exe, &f.server_exe)) {
                        out.push(f);
                    }
                }
            }
        }
        out.sort_by(|a, b| crate::engine_build::version_cmp(&b.version, &a.version).then_with(|| a.server_exe.cmp(&b.server_exe)));
        out
    }
}

fn same_exe(a: &Path, b: &Path) -> bool {
    if a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()) {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn find_ninfer_exes(root: &Path, depth: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                let skip = matches!(name.as_str(), "target" | "node_modules" | "__pycache__");
                if depth > 0 && !name.starts_with('.') && !skip {
                    walk(&p, depth - 1, out);
                }
            } else if ft.is_file() && parse_exe_name(&name).is_some() {
                out.push(p);
            }
        }
    }
    walk(root, depth, &mut out);
    out
}

fn found_from_exe(exe: &Path, origin: &str) -> Option<FoundBuild> {
    let root = exe.parent()?.to_path_buf();
    let file_name = exe.file_name()?.to_string_lossy();
    let parsed = parse_exe_name(&file_name)?;
    let recognition = match (parsed.arch, parsed.arch_label) {
        (Some(_), Some(label)) => format!("NInfer executable found by file name; architecture suffix {label}"),
        _ => "NInfer executable found by file name; no GPU architecture suffix, so Plinth cannot check which GPU it targets".into(),
    };
    Some(FoundBuild {
        engine: EngineId::Ninfer,
        version: parsed.version,
        backend: Backend::Cuda13,
        root: root.clone(),
        server_exe: exe.to_path_buf(),
        commit: None,
        origin: origin.to_string(),
        size_bytes: folder_size(&root),
        components: BTreeMap::new(),
        recognition: Some(recognition),
        missing: Vec::new(),
    })
}

fn folder_size(path: &Path) -> u64 {
    let mut total = 0u64;
    fn walk(dir: &Path, total: &mut u64) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_file() {
                if let Ok(m) = e.metadata() {
                    *total = total.saturating_add(m.len());
                }
            } else if ft.is_dir() {
                walk(&e.path(), total);
            }
        }
    }
    walk(path, &mut total);
    total
}

const ENTRY_MAGIC: &[u8; 8] = b"NINFER\0\x03";
const PART_MAGIC: &[u8; 8] = b"NINPRT\0\x03";
const FIXED_HEADER_BYTES: u64 = 32;
const PAYLOAD_ALIGNMENT: u64 = 4096;
const MAX_DIRECTORY_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug)]
struct PackDirectory {
    json: serde_json::Value,
    shards: Vec<PathBuf>,
    total_bytes: u64,
    payload_bytes: u64,
}

fn invalid_pack(path: &Path, reason: impl Into<String>) -> Error {
    Error::NotGguf { path: path.to_path_buf(), reason: reason.into() }
}

fn required_u64(value: &serde_json::Value, path: &Path, label: &str) -> Result<u64> {
    value.as_u64().filter(|v| *v > 0).ok_or_else(|| invalid_pack(path, format!("{label} must be a positive integer")))
}

fn required_framing(root: &serde_json::Value, path: &Path) -> Result<u64> {
    let object = root.as_object().ok_or_else(|| invalid_pack(path, "the directory must be a JSON object"))?;
    for key in ["components", "objects", "bindings", "uses", "files"] {
        if !object.contains_key(key) {
            return Err(invalid_pack(path, format!("the directory is missing {key}")));
        }
    }
    if !root["bindings"].is_object() || !root["uses"].is_array() {
        return Err(invalid_pack(path, "bindings must be an object and uses must be an array"));
    }
    for key in ["metadata", "provenance"] {
        // Optional metadata is deliberately not interpreted: newer producers may add fields.
        if object.get(key).is_some_and(|v| !v.is_object()) {
            return Err(invalid_pack(path, format!("{key} must be an object")));
        }
    }
    let components = root["components"].as_object().ok_or_else(|| invalid_pack(path, "components must be an object"))?;
    if !components.get("text").and_then(|v| v.get("config")).is_some_and(serde_json::Value::is_object) {
        return Err(invalid_pack(path, "components.text.config must be an object"));
    }
    for (name, component) in components {
        if !component.get("config").is_some_and(serde_json::Value::is_object) {
            return Err(invalid_pack(path, format!("component {name} has no config object")));
        }
    }
    let files = root["files"].as_array().filter(|v| !v.is_empty()).ok_or_else(|| invalid_pack(path, "files must be a nonempty array"))?;
    let mut total = 0u64;
    for (index, file) in files.iter().enumerate() {
        let bytes = required_u64(&file["payload_bytes"], path, "file payload_bytes")?;
        total = total.checked_add(bytes).ok_or_else(|| invalid_pack(path, "the declared payload size overflows u64"))?;
        let name = &file["path"];
        if index == 0 {
            if !name.is_null() {
                return Err(invalid_pack(path, "the entry file path must be null"));
            }
        } else if !name.as_str().is_some_and(|s| {
            !s.is_empty() && s != "." && s != ".." && !s.contains(['/', '\\', '\0']) && s.chars().all(|c| !c.is_control())
        }) {
            return Err(invalid_pack(path, "a continuation has an invalid sibling filename"));
        }
    }
    let objects = root["objects"].as_array().filter(|v| !v.is_empty()).ok_or_else(|| invalid_pack(path, "objects must be a nonempty array"))?;
    let mut previous_end = 0u64;
    for object in objects {
        let kind = object["kind"].as_str().ok_or_else(|| invalid_pack(path, "an object has no kind"))?;
        match kind {
            "tensor" if object["shape"].is_array() && object["format"].is_string() && object["layout"].is_string() => {}
            "resource" if object["encoding"].is_string() => {}
            "tensor" | "resource" => return Err(invalid_pack(path, "an object descriptor is incomplete")),
            _ => return Err(invalid_pack(path, format!("unknown object kind {kind}"))),
        }
        if !object["id"].as_str().is_some_and(|s| !s.is_empty()) {
            return Err(invalid_pack(path, "an object has no id"));
        }
        let offset = object["offset"].as_u64().ok_or_else(|| invalid_pack(path, "object offset must be a nonnegative integer"))?;
        let bytes = required_u64(&object["bytes"], path, "object bytes")?;
        let end = offset.checked_add(bytes).ok_or_else(|| invalid_pack(path, "an object range overflows u64"))?;
        if offset < previous_end || end > total {
            return Err(invalid_pack(path, "an object overlaps, is out of order, or exceeds the declared payload"));
        }
        previous_end = end;
    }
    Ok(total)
}

/// The files declared by a v3 directory, after validating the same required framing the local
/// reader enforces. Hub inspection uses this before downloading so a readable JSON header with a
/// truncated payload is never offered as a model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryLayout {
    pub entry_payload_bytes: u64,
    pub continuations: Vec<(String, u64)>,
}

pub fn validate_directory_json(json: &serde_json::Value) -> std::result::Result<DirectoryLayout, String> {
    let display_path = Path::new("NInfer pack");
    required_framing(json, display_path).map_err(|e| e.to_string())?;
    let files = json["files"].as_array().expect("required_framing validated files");
    let entry_payload_bytes = files[0]["payload_bytes"].as_u64().expect("required_framing validated payload_bytes");
    let continuations = files.iter().skip(1)
        .map(|f| (f["path"].as_str().expect("required_framing validated path").to_string(),
                  f["payload_bytes"].as_u64().expect("required_framing validated payload_bytes")))
        .collect();
    Ok(DirectoryLayout { entry_payload_bytes, continuations })
}

pub fn directory_payload_start(json_len: u64) -> Option<u64> {
    FIXED_HEADER_BYTES.checked_add(json_len).and_then(|end| end.checked_add(PAYLOAD_ALIGNMENT - 1))
        .map(|end| end / PAYLOAD_ALIGNMENT * PAYLOAD_ALIGNMENT)
}

pub fn expected_entry_file_bytes(json_len: u64, entry_payload_bytes: u64) -> Option<u64> {
    directory_payload_start(json_len)?.checked_add(entry_payload_bytes)
}

pub fn expected_continuation_file_bytes(payload_bytes: u64) -> Option<u64> {
    PAYLOAD_ALIGNMENT.checked_add(payload_bytes)
}

/// Read and validate the v3 framing and every payload member. A readable JSON header alone is
/// not enough to register a model: truncated weights must fail here, before launch.
fn read_pack(path: &Path) -> Result<PackDirectory> {
    use std::io::Read;

    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().at("resolve current directory")?.join(path)
    };
    let mut file = std::fs::File::open(&path).at(&path)?;
    let file_bytes = file.metadata().at(&path)?.len();
    let mut fixed = [0u8; 32];
    file.read_exact(&mut fixed).at(&path)?;
    if &fixed[..8] != ENTRY_MAGIC {
        return Err(invalid_pack(&path, "the file does not start with NInfer v3 entry magic"));
    }
    let json_bytes = u64::from_le_bytes(fixed[8..16].try_into().expect("8-byte slice"));
    if json_bytes == 0 || json_bytes > MAX_DIRECTORY_BYTES || json_bytes > file_bytes.saturating_sub(FIXED_HEADER_BYTES) {
        return Err(invalid_pack(&path, "invalid directory length"));
    }
    let mut buf = vec![0u8; json_bytes as usize];
    file.read_exact(&mut buf).at(&path)?;
    let json: serde_json::Value = serde_json::from_slice(&buf).map_err(|e| invalid_pack(&path, format!("invalid directory JSON: {e}")))?;
    let payload_bytes = required_framing(&json, &path)?;
    let metadata_end = FIXED_HEADER_BYTES.checked_add(json_bytes).ok_or_else(|| invalid_pack(&path, "directory length overflows u64"))?;
    let payload_start = metadata_end
        .checked_add(PAYLOAD_ALIGNMENT - 1)
        .map(|v| v / PAYLOAD_ALIGNMENT * PAYLOAD_ALIGNMENT)
        .ok_or_else(|| invalid_pack(&path, "payload offset overflows u64"))?;
    let files = json["files"].as_array().expect("validated above");
    let entry_payload = files[0]["payload_bytes"].as_u64().expect("validated above");
    let expected_entry = payload_start.checked_add(entry_payload).ok_or_else(|| invalid_pack(&path, "entry length overflows u64"))?;
    if file_bytes != expected_entry {
        return Err(invalid_pack(&path, format!("entry length differs from the directory (expected {expected_entry} bytes, found {file_bytes})")));
    }
    let mut shards = vec![path.clone()];
    let mut total_bytes = file_bytes;
    let mut names = HashSet::new();
    for (index, record) in files.iter().enumerate().skip(1) {
        let name = record["path"].as_str().expect("validated above");
        if !names.insert(name) {
            return Err(invalid_pack(&path, "duplicate continuation filename"));
        }
        let part_path = path.parent().unwrap_or(Path::new(".")).join(name);
        let mut part = std::fs::File::open(&part_path).map_err(|e| invalid_pack(&part_path, format!("cannot open continuation: {e}")))?;
        let length = part.metadata().at(&part_path)?.len();
        let payload = record["payload_bytes"].as_u64().expect("validated above");
        let expected = PAYLOAD_ALIGNMENT.checked_add(payload).ok_or_else(|| invalid_pack(&part_path, "continuation length overflows u64"))?;
        if length != expected {
            return Err(invalid_pack(&part_path, format!("continuation length differs from the directory (expected {expected} bytes, found {length})")));
        }
        let mut header = [0u8; 32];
        part.read_exact(&mut header).at(&part_path)?;
        let declared_index = u64::from_le_bytes(header[8..16].try_into().expect("8-byte slice"));
        if &header[..8] != PART_MAGIC || declared_index != index as u64 || header[16..32] != fixed[16..32] {
            return Err(invalid_pack(&part_path, "continuation header does not belong to this entry"));
        }
        total_bytes = total_bytes.checked_add(length).ok_or_else(|| invalid_pack(&path, "total file size overflows u64"))?;
        shards.push(part_path);
    }
    Ok(PackDirectory { json, shards, total_bytes, payload_bytes })
}

fn has_component(path: &Path, name: &str) -> bool {
    read_pack(path).ok().and_then(|pack| pack.json.get("components").and_then(|c| c.get(name)).map(|c| !c.is_null())).unwrap_or(false)
}

/// Whether the `.ninfer` file carries the vision tower and the MTP drafter.
pub fn model_components(model: &ModelFiles) -> (bool, bool) {
    let path = model.first();
    (model.facts.declares_vision || has_component(path, "vision"), has_component(path, "mtp"))
}

/// Builds the Plinth model record for a native `.ninfer` file from its header.
pub fn model_files(path: &Path) -> Result<ModelFiles> {
    if plinth_core::native::is_ninfer_override_table(&path.to_string_lossy()) {
        return Err(invalid_pack(path, "this is an optional NInfer n-gram table override, not a standalone model; choose the base .ninfer pack"));
    }
    let pack = read_pack(path)?;
    let path = &pack.shards[0];
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("model").to_string();
    let mut facts = GgufFacts::default();
    facts.version = 3;
    facts.general_type = Some("model".into());
    let v = pack.json;
    let comps = v.get("components");
    facts.declares_vision = comps.and_then(|c| c.get("vision")).is_some_and(|c| !c.is_null());
    if let Some(cfg) = comps.and_then(|c| c.get("text")).and_then(|t| t.get("config")) {
        facts.architecture = cfg.get("model_type").and_then(|x| x.as_str()).map(str::to_string)
            .or_else(|| cfg.get("architectures").and_then(|a| a.get(0)).and_then(|x| x.as_str()).map(str::to_string));
        facts.context_length = cfg.get("max_position_embeddings").and_then(|x| x.as_u64());
        facts.block_count = cfg.get("num_hidden_layers").and_then(|x| x.as_u64());
        facts.embedding_length = cfg.get("hidden_size").and_then(|x| x.as_u64());
        facts.head_count = cfg.get("num_attention_heads").and_then(|x| x.as_u64());
        facts.head_count_kv = cfg.get("num_key_value_heads").and_then(|x| x.as_u64());
        facts.key_length = cfg.get("head_dim").and_then(|x| x.as_u64());
    }
    facts.name = v.get("metadata").and_then(|m| m.get("name")).and_then(|x| x.as_str()).map(str::to_string);
    facts.data_bytes = pack.payload_bytes;
    Ok(ModelFiles { name: stem, shards: pack.shards, total_bytes: pack.total_bytes, facts, companions: Vec::new() })
}

fn preset_values(preset: PresetId, wanted_context: Option<u32>) -> (u32, u32, u32, bool) {
    // (default context, device KV capacity, host KV MiB, keep vision on)
    match preset {
        PresetId::Balanced => (16_384, 16_384, 3_072, true),
        PresetId::LongContext => (32_768, 16_384, 4_096, true),
        PresetId::LowVram => (8_192, 8_192, 2_048, true),
    }
    .pipe_with_context(wanted_context)
}

trait PresetPipe {
    fn pipe_with_context(self, wanted: Option<u32>) -> Self;
}
impl PresetPipe for (u32, u32, u32, bool) {
    fn pipe_with_context(self, wanted: Option<u32>) -> Self {
        let (default_ctx, kv, host, vision) = self;
        let ctx = wanted.unwrap_or(default_ctx).clamp(1024, 262_144);
        let kv = kv.min(ctx).max(1024);
        (ctx, kv, host, vision)
    }
}

fn readme_warning(extra: &[String]) -> Option<String> {
    // NInfer accepts duplicate options and keeps the last; the person's extra arguments come after Plinth's.
    if extra.iter().any(|a| a == "--max-context" || a.starts_with("--max-context=")) {
        Some("Your extra arguments also set --max-context; NInfer keeps the last value, so yours wins over the context shown in the plan.".into())
    } else {
        None
    }
}

impl EngineAdapter for NinferAdapter {
    fn id(&self) -> EngineId {
        EngineId::Ninfer
    }

    fn probe_support(&self, hw: &HardwareFacts) -> Support {
        let nvidia = hw.primary_gpu().is_some_and(|g| g.vendor == GpuVendor::Nvidia);
        if nvidia {
            Support {
                level: SupportLevel::Works,
                reasons: vec!["NInfer runs native .ninfer models on NVIDIA GPUs. Import your existing ninfer-serve build in place; Plinth does not download a second copy.".into()],
                warnings: Vec::new(),
            }
        } else {
            Support {
                level: SupportLevel::Unsupported,
                reasons: vec!["NInfer needs an NVIDIA GPU and the CUDA DLLs that come with its own engine folder.".into()],
                warnings: Vec::new(),
            }
        }
    }

    fn probe_model(&self, model: &ModelFiles, hw: &HardwareFacts) -> Support {
        let ninfer = model.first().extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("ninfer"));
        if !ninfer {
            return Support {
                level: SupportLevel::Unsupported,
                reasons: vec!["NInfer only runs .ninfer native model files; choose a .ninfer model for this engine.".into()],
                warnings: Vec::new(),
            };
        }
        let mut s = self.probe_support(hw);
        if s.level == SupportLevel::Works {
            s.reasons.push(format!("Uses {} in place.", model.first().display()));
        }
        s
    }

    fn discover_existing(&self) -> Vec<FoundBuild> {
        self.scan()
    }

    fn discover_existing_readonly(&self) -> Vec<FoundBuild> {
        self.scan()
    }

    fn recommend_build(&self, _hw: &HardwareFacts) -> Option<BuildRef> {
        // Never download: NInfer is supplied by the person and used in place.
        None
    }

    fn install(&self, _version: &BuildRef, _sink: &dyn Progress) -> Result<InstalledBuild> {
        Err(Error::Unsupported(
            "NInfer is not downloaded by Plinth. Add a folder with your existing NInfer build and import the found executable in place.".into(),
        ))
    }

    fn import(&self, found: &FoundBuild, _sink: &dyn Progress) -> Result<InstalledBuild> {
        if found.engine != EngineId::Ninfer {
            return Err(Error::Unsupported("this build is not a NInfer build".into()));
        }
        if !found.server_exe.is_file() {
            return Err(Error::Io {
                path: found.server_exe.clone(),
                source: std::io::Error::from(std::io::ErrorKind::NotFound),
            });
        }
        let build = BuildRef { engine: EngineId::Ninfer, version: found.version.clone(), backend: found.backend };
        let dir_name = build.dir_name();
        // The version parsed from a bare ninfer-serve.exe is always "local". Serialize
        // registration and never let a second source silently replace the first receipt.
        let _destination = lock_destination(&self.library, EngineId::Ninfer, &dir_name)?;
        let dest = self.library.build_dir(EngineId::Ninfer, &dir_name);
        let done = if let Some(done) = crate::engine_build::installed_from(&dest) {
            if same_exe(&done.server_exe, &found.server_exe) {
                done
            } else {
                return Err(Error::ImportConflict(format!(
                    "the NInfer registration '{}' already references {}. Importing {} would replace that registration while leaving both sources on disk. Remove the old registration first or give the other build a distinct versioned executable name.",
                    dir_name, done.server_exe.display(), found.server_exe.display()
                )));
            }
        } else {
            let items = vec![LinkItem { from: found.root.clone(), to: PathBuf::from(".") }];
            let meta = BuildMeta {
                build,
                commit: found.commit.clone(),
                server_exe_rel: PathBuf::from(found.server_exe.file_name().unwrap_or_default()),
                linked_components: Vec::new(),
                external_components: vec![("dir".into(), found.root.clone())],
                library_components: Vec::new(),
                imported_from: found.root.clone(),
            };
            write_referenced(&dest, &meta, &items)?
        };
        // An explicit import is the moment the selected executable answered its start-up test:
        // record what its --help and binary advertise so the parameter page can configure the
        // first launch without probing during passive catalog reads. A failed probe stays unknown.
        if known_for_build(&done).is_none() {
            discover_for_build(&done, true);
        }
        Ok(done)
    }

    fn installed(&self) -> Vec<InstalledBuild> {
        installed_builds(&self.library, EngineId::Ninfer)
    }

    fn presets(&self) -> Vec<Preset> {
        vec![
            Preset {
                id: PresetId::Balanced,
                label: "Balanced · 16K + vision".into(),
                summary: "16K context with the MTP speed-up and image input kept on, matching a tuned NInfer setup. Reuses the engine and model where they are.".into(),
            },
            Preset {
                id: PresetId::LongContext,
                label: "Long context · 32K".into(),
                summary: "32K conversation ceiling while keeping the 16K device KV pool and spilling more to pinned host memory.".into(),
            },
            Preset {
                id: PresetId::LowVram,
                label: "Low video memory · 8K".into(),
                summary: "8K context, a smaller KV pool and overlay vision residency to leave more GPU memory for other programs.".into(),
            },
        ]
    }

    fn supports_vision(&self) -> bool {
        true
    }

    fn side_inputs(&self) -> SideInputs {
        // NInfer's vision tower lives inside the .ninfer artifact and is switched on with --vision;
        // it never reads a separate mmproj file or draft model.
        SideInputs::NONE
    }

    fn plan(&self, model: &ModelFiles, opts: &LaunchOptions) -> Result<PrepPlan> {
        check_extra_args_for(EngineId::Ninfer, false, &opts.extra_args).map_err(Error::Unsupported)?;
        if model.shards.is_empty()
            || !model.first().extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("ninfer"))
        {
            return Err(Error::Unsupported(
                "NInfer launches a native .ninfer entry file. Choose the entry file and keep any continuation files beside it.".into(),
            ));
        }
        let build = crate::engine_build::selected_build(&self.library, EngineId::Ninfer, opts.build.as_ref())
            .ok_or_else(|| Error::NoBuild { engine: "NInfer".into() })?;
        let mut steps = vec![
            format!("Use the native NInfer model {} in place; nothing is copied or converted.", model.first().display()),
            format!("Start the existing NInfer executable ({}) from its own folder.", build.server_exe.display()),
        ];
        if build.mode == InstallMode::Referenced {
            steps.push("Reuse the NInfer engine folder by reference; only its path is recorded in Plinth.".into());
        }
        let mut warnings = Vec::new();
        if let Some(w) = readme_warning(&opts.extra_args) {
            warnings.push(w);
        }
        if let Some(w) = opts.tuning.ignored_warning(EngineId::Ninfer, false) {
            warnings.push(w);
        }
        let (has_vision, has_mtp) = model_components(model);
        warnings.extend(launch_plan_warnings(&build, opts, has_vision, has_mtp));
        Ok(PrepPlan {
            engine: EngineId::Ninfer,
            model: model.clone(),
            options: opts.clone(),
            build,
            steps,
            extra_disk_bytes: 0,
            warnings,
            derived: None,
            write_cap: None,
            input_identity: None,
            native_pack: None,
        })
    }

    fn prepared_readonly(&self, plan: &PrepPlan) -> Result<Prepared> {
        let model = plan.model.first();
        if !model.is_file() {
            return Err(Error::Io {
                path: model.to_path_buf(),
                source: std::io::Error::from(std::io::ErrorKind::NotFound),
            });
        }
        let port = free_port().map_err(|e| Error::Io { path: PathBuf::from("127.0.0.1"), source: e })?;
        let artifacts: BTreeMap<String, PathBuf> = BTreeMap::new();
        #[derive(serde::Serialize)]
        struct Inputs<'a> {
            engine: &'static str,
            build: &'a BuildRef,
            server_exe: String,
            shards: Vec<(String, u64, u64)>,
            options: &'a LaunchOptions,
        }
        let exe_len = std::fs::metadata(&plan.build.server_exe).at(&plan.build.server_exe)?.len();
        let mut shards = Vec::new();
        for s in &plan.model.shards {
            let m = std::fs::metadata(s).at(s)?;
            let mtime = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
            shards.push((s.to_string_lossy().into_owned(), m.len(), mtime));
        }
        let bytes = serde_json::to_vec(&Inputs {
            engine: "ninfer",
            build: &plan.build.build,
            server_exe: format!("{}:{}", plan.build.server_exe.display(), exe_len),
            shards,
            options: &plan.options,
        })
        .expect("fingerprint inputs serialise");
        let fingerprint = hex::encode(Sha256::digest(bytes));
        Ok(Prepared {
            engine: EngineId::Ninfer,
            model: plan.model.clone(),
            options: plan.options.clone(),
            build: plan.build.clone(),
            port,
            fingerprint,
            artifacts,
        })
    }

    fn prepare(&self, plan: &PrepPlan, _sink: &dyn Progress) -> Result<Prepared> {
        self.prepared_readonly(plan)
    }

    fn gpu_plan(&self, build: &InstalledBuild, _model: &ModelFiles, hw: &HardwareFacts, opts: &LaunchOptions) -> crate::gpuplan::GpuPlan {
        let caps = discover_for_build(build, false);
        device_binding(hw, opts, &caps).2
    }

    fn launch_spec(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts) -> LaunchSpec {
        let caps = discover_for_build(&prepared.build, true);
        let (has_vision, has_mtp) = model_components(&prepared.model);
        self.launch_spec_with(prepared, preset, &caps, has_vision, has_mtp, hw)
    }

    fn launch_spec_preview(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts) -> LaunchPreview {
        // A preview runs no engine program: it uses the recorded help answer if there is one,
        // and otherwise the baseline flags earlier launches passed.
        let caps = discover_for_build(&prepared.build, false);
        let (has_vision, has_mtp) = model_components(&prepared.model);
        let spec = self.launch_spec_with(prepared, preset, &caps, has_vision, has_mtp, hw);
        let plan = self.gpu_plan(&prepared.build, &prepared.model, hw, &prepared.options);
        let mut probes = Vec::new();
        if !caps.probed {
            probes.push("A real start asks this NInfer build with --help once to see which optional flags it has; explicit manual settings are passed as set and defaults use the baseline flags.".into());
        }
        LaunchPreview { spec, plan, probes }
    }
}

/// Bind the requested hardware-list cards to NVIDIA CUDA ordinals. The same binding is used
/// by the launch spec and the GPU plan, so memory/context previews cannot describe another card.
fn device_binding(hw: &HardwareFacts, opts: &LaunchOptions, caps: &Capabilities) -> (Vec<String>, Vec<(String, String)>, crate::gpuplan::GpuPlan) {
    use crate::gpuplan::{GpuPlan, Supported};

    let requested = opts.tuning.devices.clone().unwrap_or(Devices::Auto);
    let explicit = matches!(requested, Devices::Cards(_));
    let explicit_cards = match &requested { Devices::Cards(w) => Some(w.as_slice()), _ => None };
    // An explicit request that names a missing or non-NVIDIA card cannot be mapped without
    // silently collapsing it onto a subset. Leave the engine to choose and report it as unknown.
    let bad_explicit = explicit_cards.is_some_and(|w| w.iter().any(|i| !matches!(hw.gpus.get(*i), Some(g) if g.vendor == GpuVendor::Nvidia)));
    let (chosen, _) = hw.launch_gpus(&requested, Some(GpuVendor::Nvidia), opts.force_cpu, true);
    let selected = GpuSet {
        indices: if bad_explicit { Vec::new() } else {
            chosen.indices.iter().copied().filter(|i| hw.gpus.get(*i).is_some_and(|g| g.vendor == GpuVendor::Nvidia)).collect()
        },
    };
    let ordinals = hw.vendor_indices(&selected);
    let mut notes = Vec::new();
    if matches!(requested, Devices::Cpu) {
        notes.push("NInfer needs an NVIDIA GPU; the CPU device choice is ignored.".to_string());
    }
    for index in explicit_cards.into_iter().flatten() {
        match hw.gpus.get(*index) {
            Some(g) if g.vendor != GpuVendor::Nvidia => notes.push(format!("Card {} ({}) is not NVIDIA; NInfer cannot use that selection.", index + 1, g.name)),
            None => notes.push(format!("Card {} has no hardware facts and was not replaced with another card.", index + 1)),
            _ => {}
        }
    }
    let mut plan = if bad_explicit {
        GpuPlan::engine_chooses(
            requested.clone(),
            Supported::Unknown,
            "the explicit selection includes a card that is missing or not NVIDIA; NInfer was left to choose its own device; select only NVIDIA cards",
            GpuSet::default(),
            Vec::new(),
        )
    } else if ordinals.len() != selected.indices.len() {
        GpuPlan::engine_chooses(requested.clone(), Supported::Unknown, "the selected cards have no stable NVIDIA CUDA ordinal mapping", GpuSet::default(), Vec::new())
    } else if !explicit {
        let assumed = selected.indices.first().copied().map(|i| GpuSet { indices: vec![i] }).unwrap_or_default();
        GpuPlan::engine_chooses(requested.clone(), Supported::ChoosesItself, "NInfer chooses its default CUDA device when no explicit card list is requested", assumed, Vec::new())
    } else if ordinals.is_empty() {
        GpuPlan::engine_chooses(requested.clone(), Supported::Unknown, "none of the explicitly selected cards is a usable NVIDIA CUDA device; choose an NVIDIA card before launch", GpuSet::default(), Vec::new())
    } else if ordinals.len() == 1 {
        if caps.has("--device") {
            GpuPlan::one_of(requested.clone(), Supported::OneDevice { flag: "--device" }, selected.indices[0], vec!["--device".into(), ordinals[0].to_string()])
                .with_env(vec![("CUDA_DEVICE_ORDER".into(), "PCI_BUS_ID".into())])
        } else {
            GpuPlan::one_of(requested.clone(), Supported::ChoosesItself, selected.indices[0], Vec::new())
                .with_env(GpuPlan::cuda_visibility(&ordinals))
                .with_note("This build has no --device flag; CUDA visibility preserves the selected card.")
        }
    } else if caps.has("--devices") {
        let list = ordinals.iter().map(usize::to_string).collect::<Vec<_>>().join(",");
        GpuPlan::cards(
            requested.clone(),
            Supported::DeviceList { flag: "--devices", form: crate::multigpu::ValueForm::Comma },
            selected.clone(),
            vec!["--devices".into(), list],
        )
        .with_env(vec![("CUDA_DEVICE_ORDER".into(), "PCI_BUS_ID".into())])
    } else {
        GpuPlan::engine_chooses(
            requested.clone(),
            Supported::Unclear { why: "the build documents no multi-device list".into() },
            "This NInfer build does not document a multi-device spread. All requested cards remain visible, but which of them runs is unknown; select one card for a guaranteed choice.",
            selected.clone(),
            Vec::new(),
        )
        .with_env(GpuPlan::cuda_visibility(&ordinals))
        .with_note("The multi-card request was not collapsed to the first card; unsupported spreading is reported instead.")
    };
    for note in notes {
        plan = plan.with_note(note);
    }
    // The launch and the preview consume the exact same binding, including the unsupported
    // multi-card case; there is no second device-collapse implementation to drift apart.
    let args = plan.args.clone();
    let env = plan.env.clone();
    (args, env, plan)
}

impl NinferAdapter {
    fn launch_spec_with(
        &self,
        prepared: &Prepared,
        preset: &Preset,
        caps: &Capabilities,
        has_vision: bool,
        has_mtp: bool,
        hw: &HardwareFacts,
    ) -> LaunchSpec {
        let model = prepared.model.first();
        let alias = prepared.options.alias.clone().unwrap_or_else(|| prepared.model.name.clone());
        let t = &prepared.options.tuning;
        let (ctx, preset_kv, preset_host, _vision) = preset_values(preset.id, prepared.options.context);
        let kv_text = match t.ninfer_kv_capacity {
            Some(ConversationCache::Auto) => "auto".to_string(),
            Some(ConversationCache::Mib(n)) => n.to_string(),
            None => preset_kv.to_string(),
        };
        let numeric_kv = match t.ninfer_kv_capacity {
            Some(ConversationCache::Auto) => None,
            Some(ConversationCache::Mib(n)) => Some(n),
            None => Some(preset_kv),
        };
        let parallel = t.parallel.unwrap_or(1).max(1);
        let ring_explicit = t.ninfer_kv_ring == Some(true)
            || t.ninfer_kv_ring_window.is_some()
            || t.ninfer_kv_ring_retrieve.is_some();
        let ring_auto = caps.kvmem_ring
            && t.ninfer_kv_ring != Some(false)
            && numeric_kv.is_some_and(|kv| kv < ctx)
            && parallel == 1;
        // A probed build without the ring switches keeps them off; an unprobed build lets an
        // explicit manual request pass through rather than silently dropping it.
        let ring_allowed = caps.kvmem_ring || (!caps.probed && ring_explicit);
        let ring_active = ring_allowed && t.ninfer_kv_ring != Some(false) && (ring_explicit || ring_auto);
        // Explicit options survive an unread capability cache; confirmed-missing flags stay omitted.
        let allow = |flag: &str| caps.has(flag) || !caps.probed;

        let mut args: Vec<String> = Vec::new();
        macro_rules! push {
            ($($v:expr),+ $(,)?) => { $( args.push(($v).to_string()); )+ };
        }
        args.push(model.to_string_lossy().into_owned());
        push!("--host", "127.0.0.1");
        push!("--port", prepared.port);
        push!("--model-id", alias);
        push!("--max-context", ctx);

        if caps.has("--kv-capacity") {
            push!("--kv-capacity", kv_text);
        }
        let dtype = t.ninfer_kv_dtype.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("k8v4");
        let dtype_ok = !caps.probed || caps.kv_dtype_options().iter().any(|o| o.eq_ignore_ascii_case(dtype));
        if caps.has("--kv-dtype") && dtype_ok {
            push!("--kv-dtype", dtype);
        }

        let host_kv = t.ninfer_host_kv_mib.unwrap_or(preset_host);
        if t.ninfer_host_cache_mib.is_some() && allow("--host-cache-mib") {
            push!("--host-cache-mib", t.ninfer_host_cache_mib.unwrap_or(0));
        } else if caps.has("--host-kv-mib") {
            push!("--host-kv-mib", host_kv);
        }
        if let Some(v) = t.ninfer_kv_headroom_mib {
            if allow("--kv-headroom-mib") {
                push!("--kv-headroom-mib", v);
            }
        }

        let graphs_on = t.ninfer_cuda_graphs.unwrap_or(true);
        if graphs_on {
            if caps.has("--cuda-graph-allowance-mib") {
                push!("--cuda-graph-allowance-mib", t.ninfer_cuda_graph_allowance_mib.unwrap_or(0));
            }
        } else if caps.has("--no-cuda-graph") {
            push!("--no-cuda-graph");
        }

        if caps.has("--prefill-chunk") {
            push!("--prefill-chunk", t.prefill.unwrap_or(1024));
        }

        let spec_on = match t.drafting {
            Some(Drafting::Off) => false,
            Some(Drafting::Mtp) => has_mtp,
            Some(Drafting::Auto) | None => has_mtp,
        };
        let spec_supported = !caps.probed || caps.spec_kind_options().iter().any(|s| s == "mtp");
        if spec_on && caps.has("--spec") && spec_supported {
            push!("--spec", "mtp");
            if caps.has("--draft-tokens") {
                push!("--draft-tokens", t.ninfer_draft_tokens.unwrap_or(1));
            }
            if caps.has("--mtp-attention-window") {
                push!("--mtp-attention-window", t.ninfer_mtp_attention_window.unwrap_or(8));
            }
        }

        let max_tokens = t.ninfer_default_max_tokens.unwrap_or(if preset.id == PresetId::LowVram {
            8192
        } else if preset.id == PresetId::LongContext {
            16384
        } else {
            12288
        });
        if caps.has("--default-max-tokens") {
            push!("--default-max-tokens", max_tokens);
        }
        let effort = t.ninfer_reasoning_effort.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("none");
        let effort_ok = !caps.probed || caps.reasoning_effort_options().iter().any(|o| o.eq_ignore_ascii_case(effort));
        if caps.has("--default-reasoning-effort") && effort_ok {
            push!("--default-reasoning-effort", effort);
        }
        if caps.has("--max-concurrency") {
            push!("--max-concurrency", if ring_active { 1 } else { parallel });
        }
        let shared_prefixes = if ring_active { 0 } else { t.ninfer_max_shared_prefixes.unwrap_or(7) };
        if caps.has("--max-shared-prefixes") {
            push!("--max-shared-prefixes", shared_prefixes);
        }
        if caps.has("--presence-penalty") {
            push!("--presence-penalty", decimal_word(t.ninfer_presence_penalty.as_deref(), 0.0));
        }
        if caps.has("--temperature") {
            push!("--temperature", decimal_word(t.ninfer_temperature.as_deref(), 0.8));
        }
        if caps.has("--top-p") {
            push!("--top-p", decimal_word(t.ninfer_top_p.as_deref(), 0.9));
        }
        if caps.has("--top-k") {
            push!("--top-k", t.ninfer_top_k.unwrap_or(20));
        }
        if let Some(v) = t.ninfer_min_p.as_deref() {
            if allow("--min-p") {
                push!("--min-p", decimal_word(Some(v), 0.0));
            }
        }
        if t.ninfer_greedy == Some(true) && allow("--greedy") {
            push!("--greedy");
        }
        if t.ninfer_structured_output == Some(true) && allow("--structured-output") {
            push!("--structured-output");
        }
        if t.ninfer_derive_session_keys.unwrap_or(true) && caps.has("--derive-session-keys") {
            push!("--derive-session-keys");
        }
        let policy = t.ninfer_context_cache_policy.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("rolling");
        let policy_ok = !caps.probed || caps.cache_policy_options().iter().any(|o| o.eq_ignore_ascii_case(policy));
        if caps.has("--context-cache-policy") && policy_ok {
            push!("--context-cache-policy", policy);
        }
        let anchors_on = t.ninfer_auto_long_anchors.unwrap_or(true);
        if anchors_on && caps.has("--auto-long-anchors") {
            push!("--auto-long-anchors");
        }
        if anchors_on && caps.has("--long-anchor-spacing") {
            push!("--long-anchor-spacing", t.ninfer_long_anchor_spacing.unwrap_or(0));
        }
        if caps.has("--default-thinking-budget") {
            push!("--default-thinking-budget", t.ninfer_thinking_budget.unwrap_or(600));
        }

        let pictures_off = matches!(prepared.options.mmproj, Some(crate::MmprojChoice::Off));
        let vision_on = !pictures_off && t.ninfer_vision.unwrap_or(has_vision);
        if vision_on && caps.has("--vision") {
            push!("--vision");
            let default_residency = (preset.id == PresetId::LowVram).then_some("overlay");
            let residency = t.ninfer_vision_residency.as_deref().map(str::trim).filter(|s| !s.is_empty()).or(default_residency);
            if let Some(r) = residency {
                if caps.has("--vision-residency") && caps.vision_residency_options().iter().any(|o| o.eq_ignore_ascii_case(r)) {
                    push!("--vision-residency", r);
                }
            }
            if let Some(v) = t.ninfer_vision_max_merged {
                if allow("--vision-max-merged") {
                    push!("--vision-max-merged", v);
                }
            }
        }
        if let Some(v) = t.ninfer_media_cache_mib {
            if allow("--media-cache-mib") {
                push!("--media-cache-mib", v);
            }
        }

        if let Some(path) = t.ninfer_disk_kv_path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if allow("--disk-kv-path") {
                push!("--disk-kv-path", path);
                if let Some(gib) = t.ninfer_disk_kv_gib {
                    if allow("--disk-kv-gib") {
                        push!("--disk-kv-gib", gib);
                    }
                }
                if t.ninfer_disk_kv_restore == Some(true) && allow("--disk-kv-restore") {
                    push!("--disk-kv-restore");
                }
            }
        }

        // Optional KV ring switches are environment variables, not command-line options.
        let mut env: BTreeMap<String, String> = BTreeMap::new();
        if caps.kvmem_ring || ring_active {
            if caps.host_pageable {
                env.insert("NINFER_HOST_PAGEABLE".into(), "1".into());
            }
            if caps.host_backed_reuse {
                env.insert("NINFER_KV_REUSE_HOSTBACKED".into(), "1".into());
            }
            if caps.ternary_fast {
                env.insert("NINFER_TERNARY_PTQ1_FAST".into(), "1".into());
            }
            if ring_active {
                let window = t.ninfer_kv_ring_window.unwrap_or_else(|| numeric_kv.unwrap_or(ctx.min(16_384)).max(1024));
                env.insert("NINFER_KV_WINDOW".into(), window.to_string());
                if let Some(retrieve) = t.ninfer_kv_ring_retrieve {
                    env.insert("NINFER_KV_RETRIEVE".into(), retrieve.to_string());
                }
                env.insert("NINFER_KV_RING".into(), "1".into());
            }
        }

        let (device_args, device_env, _) = device_binding(hw, &prepared.options, caps);
        args.extend(device_args);
        env.extend(device_env);

        // The person's own extra arguments come last: NInfer keeps the last value of a repeated option.
        args.extend(prepared.options.extra_args.iter().cloned());
        LaunchSpec {
            engine: EngineId::Ninfer,
            command: prepared.build.server_exe.clone(),
            args,
            env,
            env_clear: false,
            cwd: prepared.build.bin_dir.clone(),
            endpoint: Endpoint { port: prepared.port, health_path: "/health".into(), alias },
            files: Vec::new(),
        }
    }
}

fn decimal_word(text: Option<&str>, default: f64) -> String {
    let n = text.and_then(|s| s.trim().parse::<f64>().ok()).unwrap_or(default);
    let mut s = format!("{n:.6}");
    while s.contains('.') && s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    if s == "-0" {
        s = "0".into();
    }
    s
}

fn launch_plan_warnings(build: &InstalledBuild, opts: &LaunchOptions, has_vision: bool, has_mtp: bool) -> Vec<String> {
    let caps = discover_for_build(build, false);
    let t = &opts.tuning;
    let mut warnings = Vec::new();
    if !caps.probed
        && (t.ninfer_host_cache_mib.is_some()
            || t.ninfer_kv_headroom_mib.is_some()
            || t.ninfer_min_p.is_some()
            || t.ninfer_greedy.is_some()
            || t.ninfer_structured_output.is_some()
            || t.ninfer_vision_max_merged.is_some()
            || t.ninfer_media_cache_mib.is_some()
            || t.ninfer_disk_kv_path.is_some()
            || t.ninfer_kv_ring == Some(true)
            || t.ninfer_kv_ring_window.is_some()
            || t.ninfer_kv_ring_retrieve.is_some())
    {
        warnings.push("This NInfer build has not answered --help yet; explicit manual settings are passed as set and the engine decides whether it accepts them.".into());
    }
    if matches!(t.devices, Some(Devices::Cpu)) {
        warnings.push("NInfer needs an NVIDIA GPU; the CPU device choice is ignored.".into());
    }
    if t.ninfer_disk_kv_gib.is_some() && t.ninfer_disk_kv_path.is_none() {
        warnings.push("The disk KV size only takes effect together with a disk KV path; fill in the disk KV path too.".into());
    }
    if t.drafting == Some(Drafting::Mtp) && !has_mtp {
        warnings.push("This model has no MTP component, so --spec mtp is not passed.".into());
    }
    if t.ninfer_vision == Some(true) && !has_vision {
        warnings.push("This model has no vision component; --vision is still passed and the engine decides.".into());
    }
    let ring_requested = t.ninfer_kv_ring == Some(true) || t.ninfer_kv_ring_window.is_some() || t.ninfer_kv_ring_retrieve.is_some();
    if ring_requested && t.ninfer_kv_ring != Some(false) {
        if t.parallel.unwrap_or(1) != 1 {
            warnings.push("The optional KV ring requires --max-concurrency 1; the request count is set to 1 while the ring is on.".into());
        }
        if t.ninfer_max_shared_prefixes.is_some_and(|n| n > 0) {
            warnings.push("The optional KV ring requires --max-shared-prefixes 0; the shared-prefix count is set to 0 while the ring is on.".into());
        }
        if caps.probed && !caps.kvmem_ring {
            warnings.push("This NInfer build has no optional KV ring cache; the KV ring settings are not used.".into());
        }
    }
    if caps.probed {
        let mut missing = Vec::new();
        macro_rules! miss {
            ($field:expr, $flag:expr) => {
                if $field.is_some() && !caps.has($flag) && !missing.contains(&$flag) {
                    missing.push($flag);
                }
            };
        }
        miss!(t.ninfer_host_cache_mib, "--host-cache-mib");
        miss!(t.ninfer_kv_headroom_mib, "--kv-headroom-mib");
        miss!(t.ninfer_disk_kv_path, "--disk-kv-path");
        miss!(t.ninfer_disk_kv_gib, "--disk-kv-gib");
        miss!(t.ninfer_disk_kv_restore, "--disk-kv-restore");
        miss!(t.ninfer_vision, "--vision");
        miss!(t.ninfer_vision_residency, "--vision-residency");
        miss!(t.ninfer_vision_max_merged, "--vision-max-merged");
        miss!(t.ninfer_media_cache_mib, "--media-cache-mib");
        miss!(t.ninfer_min_p, "--min-p");
        miss!(t.ninfer_greedy, "--greedy");
        miss!(t.ninfer_structured_output, "--structured-output");
        miss!(t.ninfer_max_shared_prefixes, "--max-shared-prefixes");
        miss!(t.ninfer_derive_session_keys, "--derive-session-keys");
        miss!(t.ninfer_auto_long_anchors, "--auto-long-anchors");
        miss!(t.ninfer_long_anchor_spacing, "--long-anchor-spacing");
        miss!(t.ninfer_draft_tokens, "--draft-tokens");
        miss!(t.ninfer_mtp_attention_window, "--mtp-attention-window");
        if !missing.is_empty() {
            warnings.push(format!("This NInfer build does not list {}; those settings are left out of the launch.", missing.join(", ")));
        }
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::Devices;

    fn full_caps(kvmem: bool) -> Capabilities {
        let mut c = Capabilities { probed: true, ..Default::default() };
        for f in [
            "--host", "--port", "--model-id", "--max-context", "--kv-capacity", "--kv-dtype", "--host-kv-mib",
            "--host-cache-mib", "--kv-headroom-mib", "--cuda-graph-allowance-mib", "--no-cuda-graph", "--prefill-chunk",
            "--spec", "--draft-tokens", "--mtp-attention-window", "--default-max-tokens", "--default-reasoning-effort",
            "--max-concurrency", "--max-shared-prefixes", "--presence-penalty", "--temperature", "--top-p", "--top-k",
            "--min-p", "--greedy", "--structured-output", "--derive-session-keys", "--context-cache-policy",
            "--auto-long-anchors", "--long-anchor-spacing", "--default-thinking-budget", "--vision", "--vision-residency",
            "--vision-max-merged", "--media-cache-mib", "--disk-kv-path", "--disk-kv-gib", "--disk-kv-restore",
            "--device", "--devices",
        ] {
            c.flags.insert(f.to_string());
        }
        c.kvmem_ring = kvmem;
        c.host_pageable = kvmem;
        c.host_backed_reuse = kvmem;
        c.ternary_fast = kvmem;
        c
    }

    fn mixed_hardware() -> HardwareFacts {
        let gpu = |name: &str, vendor: GpuVendor| crate::hardware::GpuFacts {
            name: name.into(),
            vendor,
            vram_total_mib: 16 * 1024,
            vram_free_mib: Some(12 * 1024),
            compute_capability: (vendor == GpuVendor::Nvidia).then_some((12, 0)),
            driver_version: None,
            uuid: None,
        };
        HardwareFacts {
            gpus: vec![
                gpu("Intel Arc", GpuVendor::Intel),
                gpu("NVIDIA helper", GpuVendor::Nvidia),
                gpu("NVIDIA render", GpuVendor::Nvidia),
            ],
            ram_total_bytes: 64 * 1024 * 1024 * 1024,
            ram_free_bytes: None,
        }
    }

    fn prepared_with(tuning: Tuning, extra: Vec<String>) -> Prepared {
        Prepared {
            engine: EngineId::Ninfer,
            model: ModelFiles {
                name: "Demo".into(),
                shards: vec![PathBuf::from("demo.ninfer")],
                total_bytes: 0,
                facts: GgufFacts::default(),
                companions: Vec::new(),
            },
            options: LaunchOptions { context: Some(4096), tuning, extra_args: extra, ..Default::default() },
            build: InstalledBuild {
                build: BuildRef { engine: EngineId::Ninfer, version: "120a".into(), backend: Backend::Cuda13 },
                root: PathBuf::from("engine-root"),
                bin_dir: PathBuf::from("engine-bin"),
                server_exe: PathBuf::from("engine-bin/ninfer-serve-120a.exe"),
                mode: InstallMode::Referenced,
                commit: None,
                components: BTreeMap::new(),
            },
            port: 1221,
            fingerprint: "x".into(),
            artifacts: BTreeMap::new(),
        }
    }

    fn preset(id: PresetId) -> Preset {
        Preset { id, label: String::new(), summary: String::new() }
    }

    fn value_after(args: &[String], flag: &str) -> Option<String> {
        let i = args.iter().position(|a| a == flag)?;
        args.get(i + 1).cloned()
    }

    #[test]
    fn ninfer_custom_flags_are_written_from_tuning() {
        let tuning = Tuning {
            ninfer_kv_dtype: Some("bf16".into()),
            ninfer_kv_capacity: Some(ConversationCache::Auto),
            ninfer_host_kv_mib: Some(4096),
            ninfer_cuda_graphs: Some(false),
            prefill: Some(2048),
            parallel: Some(2),
            drafting: Some(Drafting::Off),
            ninfer_default_max_tokens: Some(4096),
            ninfer_reasoning_effort: Some("high".into()),
            ninfer_temperature: Some("0.3".into()),
            ninfer_top_p: Some("0.95".into()),
            ninfer_top_k: Some(10),
            ninfer_presence_penalty: Some("1.5".into()),
            ninfer_min_p: Some("0.05".into()),
            ninfer_greedy: Some(true),
            ninfer_structured_output: Some(true),
            ninfer_vision: Some(false),
            ninfer_disk_kv_path: Some("/tmp/ninfer-kv".into()),
            ninfer_disk_kv_gib: Some(16),
            ninfer_disk_kv_restore: Some(true),
            ninfer_derive_session_keys: Some(false),
            ninfer_auto_long_anchors: Some(false),
            ninfer_context_cache_policy: Some("default".into()),
            ninfer_max_shared_prefixes: Some(3),
            devices: Some(Devices::Cards(vec![1])),
            ..Default::default()
        };
        let p = prepared_with(tuning, vec!["--custom".into(), "1".into()]);
        let spec = NinferAdapter::new(Library::new(std::env::temp_dir())).launch_spec_with(&p, &preset(PresetId::Balanced), &full_caps(false), true, true, &mixed_hardware());
        assert_eq!(value_after(&spec.args, "--kv-dtype").as_deref(), Some("bf16"));
        assert_eq!(value_after(&spec.args, "--kv-capacity").as_deref(), Some("auto"));
        assert_eq!(value_after(&spec.args, "--host-kv-mib").as_deref(), Some("4096"));
        assert_eq!(value_after(&spec.args, "--prefill-chunk").as_deref(), Some("2048"));
        assert_eq!(value_after(&spec.args, "--max-concurrency").as_deref(), Some("2"));
        assert_eq!(value_after(&spec.args, "--default-max-tokens").as_deref(), Some("4096"));
        assert_eq!(value_after(&spec.args, "--default-reasoning-effort").as_deref(), Some("high"));
        assert_eq!(value_after(&spec.args, "--temperature").as_deref(), Some("0.3"));
        assert_eq!(value_after(&spec.args, "--top-p").as_deref(), Some("0.95"));
        assert_eq!(value_after(&spec.args, "--top-k").as_deref(), Some("10"));
        assert_eq!(value_after(&spec.args, "--presence-penalty").as_deref(), Some("1.5"));
        assert_eq!(value_after(&spec.args, "--min-p").as_deref(), Some("0.05"));
        assert_eq!(value_after(&spec.args, "--max-shared-prefixes").as_deref(), Some("3"));
        assert_eq!(value_after(&spec.args, "--context-cache-policy").as_deref(), Some("default"));
        assert_eq!(value_after(&spec.args, "--disk-kv-path").as_deref(), Some("/tmp/ninfer-kv"));
        assert_eq!(value_after(&spec.args, "--disk-kv-gib").as_deref(), Some("16"));
        assert_eq!(value_after(&spec.args, "--device").as_deref(), Some("0"));
        assert!(spec.args.iter().any(|a| a == "--no-cuda-graph"));
        assert!(!spec.args.iter().any(|a| a == "--cuda-graph-allowance-mib"));
        assert!(spec.args.iter().any(|a| a == "--greedy"));
        assert!(spec.args.iter().any(|a| a == "--structured-output"));
        assert!(spec.args.iter().any(|a| a == "--disk-kv-restore"));
        assert!(!spec.args.iter().any(|a| a == "--spec"));
        assert!(!spec.args.iter().any(|a| a == "--vision"));
        assert!(!spec.args.iter().any(|a| a == "--derive-session-keys"));
        assert!(!spec.args.iter().any(|a| a == "--auto-long-anchors"));
        assert_eq!(spec.args[spec.args.len() - 2..], ["--custom", "1"]);
        assert_eq!(spec.env.get("CUDA_DEVICE_ORDER").map(String::as_str), Some("PCI_BUS_ID"));
    }

    #[test]
    fn unprobed_ninfer_passes_explicit_options_instead_of_dropping_them() {
        let tuning = Tuning {
            ninfer_host_cache_mib: Some(1024),
            ninfer_kv_headroom_mib: Some(512),
            ninfer_min_p: Some("0.05".into()),
            ninfer_greedy: Some(true),
            ninfer_structured_output: Some(true),
            ninfer_vision_max_merged: Some(2),
            ninfer_media_cache_mib: Some(64),
            ninfer_disk_kv_path: Some("/tmp/ninfer-kv".into()),
            ninfer_disk_kv_gib: Some(8),
            ninfer_disk_kv_restore: Some(true),
            ninfer_kv_ring: Some(true),
            ninfer_kv_ring_window: Some(2048),
            ninfer_kv_ring_retrieve: Some(1024),
            ninfer_vision: Some(true),
            ..Default::default()
        };
        let p = prepared_with(tuning, Vec::new());
        let spec = NinferAdapter::new(Library::new(std::env::temp_dir())).launch_spec_with(&p, &preset(PresetId::Balanced), &Capabilities::default(), true, true, &HardwareFacts::default());
        assert_eq!(value_after(&spec.args, "--host-cache-mib").as_deref(), Some("1024"));
        assert_eq!(value_after(&spec.args, "--kv-headroom-mib").as_deref(), Some("512"));
        assert_eq!(value_after(&spec.args, "--min-p").as_deref(), Some("0.05"));
        assert!(spec.args.iter().any(|a| a == "--greedy"));
        assert!(spec.args.iter().any(|a| a == "--structured-output"));
        assert_eq!(value_after(&spec.args, "--vision-max-merged").as_deref(), Some("2"));
        assert_eq!(value_after(&spec.args, "--media-cache-mib").as_deref(), Some("64"));
        assert_eq!(value_after(&spec.args, "--disk-kv-path").as_deref(), Some("/tmp/ninfer-kv"));
        assert_eq!(value_after(&spec.args, "--disk-kv-gib").as_deref(), Some("8"));
        assert!(spec.args.iter().any(|a| a == "--disk-kv-restore"));
        assert_eq!(spec.env.get("NINFER_KV_WINDOW").map(String::as_str), Some("2048"));
        assert_eq!(spec.env.get("NINFER_KV_RETRIEVE").map(String::as_str), Some("1024"));
        assert_eq!(spec.env.get("NINFER_KV_RING").map(String::as_str), Some("1"));
    }

    #[test]
    fn kv_ring_is_only_enabled_when_the_build_carries_it() {
        let tuning = Tuning {
            ninfer_kv_ring: Some(true),
            ninfer_kv_ring_retrieve: Some(8192),
            parallel: Some(2),
            ninfer_max_shared_prefixes: Some(5),
            ..Default::default()
        };
        let p = prepared_with(tuning, Vec::new());
        let adapter = NinferAdapter::new(Library::new(std::env::temp_dir()));
        let spec = adapter.launch_spec_with(&p, &preset(PresetId::Balanced), &full_caps(true), true, true, &HardwareFacts::default());
        assert_eq!(spec.env.get("NINFER_KV_WINDOW").map(String::as_str), Some("4096"));
        assert_eq!(spec.env.get("NINFER_KV_RETRIEVE").map(String::as_str), Some("8192"));
        assert_eq!(spec.env.get("NINFER_KV_RING").map(String::as_str), Some("1"));
        assert_eq!(spec.env.get("NINFER_HOST_PAGEABLE").map(String::as_str), Some("1"));
        assert_eq!(value_after(&spec.args, "--max-concurrency").as_deref(), Some("1"));
        assert_eq!(value_after(&spec.args, "--max-shared-prefixes").as_deref(), Some("0"));

        let plain = adapter.launch_spec_with(&p, &preset(PresetId::Balanced), &full_caps(false), true, true, &mixed_hardware());
        assert!(!plain.env.contains_key("NINFER_KV_WINDOW"));
        assert_eq!(value_after(&plain.args, "--max-shared-prefixes").as_deref(), Some("5"));
    }

    #[test]
    fn flags_absent_from_the_build_help_are_left_out() {
        let mut caps = Capabilities { probed: true, ..Default::default() };
        for f in ["--host", "--port", "--model-id", "--max-context", "--kv-capacity", "--host-kv-mib"] {
            caps.flags.insert(f.to_string());
        }
        let tuning = Tuning {
            ninfer_disk_kv_path: Some("/tmp/ninfer-kv".into()),
            ninfer_disk_kv_gib: Some(16),
            ninfer_cuda_graphs: Some(true),
            ninfer_vision: Some(true),
            ..Default::default()
        };
        let p = prepared_with(tuning, Vec::new());
        let spec = NinferAdapter::new(Library::new(std::env::temp_dir())).launch_spec_with(&p, &preset(PresetId::Balanced), &caps, true, true, &HardwareFacts::default());
        assert!(!spec.args.iter().any(|a| a == "--disk-kv-path"));
        assert!(!spec.args.iter().any(|a| a == "--cuda-graph-allowance-mib"));
        assert!(!spec.args.iter().any(|a| a == "--vision"));
        assert!(spec.args.contains(&"--max-context".to_string()));
    }

    #[test]
    fn parses_supported_ninfer_executable_names() {
        let names = [
            ("ninfer-serve-86.exe", "86", Some("86")),
            ("ninfer-serve-89.exe", "89", Some("89")),
            ("ninfer-serve-120a.exe", "120a", Some("120a")),
            ("NInfer-Serve-SM120A.EXE", "sm120a", Some("120a")),
            ("ninfer-serve-120a-fast.exe", "120a-fast", Some("120a")),
            ("ninfer-serve.exe", "local", None),
        ];
        for (name, version, arch) in names {
            let parsed = parse_exe_name(name).unwrap_or_else(|| panic!("{name} was not recognised"));
            assert_eq!(parsed.version, version, "{name}");
            assert_eq!(parsed.arch, arch, "{name}");
        }
    }

    #[test]
    fn rejects_non_ninfer_and_backup_executables() {
        for name in [
            "ninfer.exe",
            "ninfer-server.exe",
            "ninfer-serve-120a-orig.exe",
            "ninfer-serve-120a.exe.bak",
            "ninfer-serve-120a-backup.exe",
            "ninfer-serve-120a.tmp",
            "other-serve.exe",
        ] {
            assert!(parse_exe_name(name).is_none(), "{name} should not be accepted");
        }
    }

    #[test]
    fn finds_plain_and_architecture_builds_and_skips_backups() {
        let dir = tempfile::tempdir().unwrap();
        let engine = dir.path().join("engine");
        std::fs::create_dir_all(&engine).unwrap();
        std::fs::write(engine.join("ninfer-serve-120a.exe"), b"x").unwrap();
        std::fs::write(engine.join("ninfer-serve-120a-orig.exe"), b"x").unwrap();
        std::fs::write(engine.join("ninfer-serve.exe"), b"x").unwrap();
        std::fs::write(engine.join("ninfer-serve-89.exe"), b"x").unwrap();
        let exes = find_ninfer_exes(dir.path(), 4);
        let mut names: Vec<String> = exes.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["ninfer-serve-120a.exe", "ninfer-serve-89.exe", "ninfer-serve.exe"]);
        let plain = found_from_exe(&engine.join("ninfer-serve.exe"), "test").unwrap();
        assert_eq!(plain.version, "local");
        let arch = found_from_exe(&engine.join("ninfer-serve-120a.exe"), "test").unwrap();
        assert_eq!(arch.version, "120a");
        assert!(arch.recognition.unwrap().contains("sm_120a"));
    }

    fn test_directory(files: serde_json::Value, payload_bytes: u64) -> serde_json::Value {
        serde_json::json!({
            "components": {"text": {"config": {"model_type": "qwen3_5", "max_position_embeddings": 32768}}},
            "objects": [{"id": "weights", "kind": "resource", "encoding": "raw", "offset": 0, "bytes": payload_bytes}],
            "bindings": {}, "uses": [], "files": files,
            "metadata": {"name": "Demo", "future_optional_metadata": {"anything": [1, 2, 3]}},
            "provenance": {"future_producer": "unknown-but-valid"}
        })
    }

    fn write_test_entry(path: &Path, directory: &serde_json::Value, actual_payload: usize) {
        let json = serde_json::to_vec(directory).unwrap();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(ENTRY_MAGIC);
        bytes.extend_from_slice(&(json.len() as u64).to_le_bytes());
        bytes.extend_from_slice(&[7u8; 16]);
        bytes.extend_from_slice(&json);
        bytes.resize(bytes.len().div_ceil(PAYLOAD_ALIGNMENT as usize) * PAYLOAD_ALIGNMENT as usize, 0);
        bytes.resize(bytes.len() + actual_payload, 9);
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn pack_with_unfamiliar_optional_metadata_is_valid() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.ninfer");
        let directory = test_directory(serde_json::json!([{"path": null, "payload_bytes": 32}]), 32);
        write_test_entry(&path, &directory, 32);
        let model = model_files(&path).unwrap();
        assert_eq!(model.total_bytes, PAYLOAD_ALIGNMENT + 32);
        assert_eq!(model.facts.data_bytes, 32);
        assert_eq!(model.facts.name.as_deref(), Some("Demo"));
    }

    #[test]
    fn readable_header_with_missing_payload_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("truncated.ninfer");
        let directory = test_directory(serde_json::json!([{"path": null, "payload_bytes": 4096}]), 4096);
        write_test_entry(&path, &directory, 0);
        let error = model_files(&path).unwrap_err().to_string();
        assert!(error.contains("entry length differs"), "{error}");
    }

    #[test]
    fn an_ngram_override_table_is_not_a_standalone_model() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.ngram-q8.ninfer");
        let directory = test_directory(serde_json::json!([{"path": null, "payload_bytes": 32}]), 32);
        write_test_entry(&path, &directory, 32);
        let error = model_files(&path).unwrap_err().to_string();
        assert!(error.contains("n-gram table override"), "{error}");
    }

    #[test]
    fn multipart_pack_checks_every_continuation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.ninfer");
        let directory = test_directory(
            serde_json::json!([
                {"path": null, "payload_bytes": 16},
                {"path": "demo.part", "payload_bytes": 32}
            ]),
            48,
        );
        write_test_entry(&path, &directory, 16);
        let mut part = Vec::new();
        part.extend_from_slice(PART_MAGIC);
        part.extend_from_slice(&1u64.to_le_bytes());
        part.extend_from_slice(&[7u8; 16]);
        part.resize(PAYLOAD_ALIGNMENT as usize + 32, 8);
        let part_path = dir.path().join("demo.part");
        std::fs::write(&part_path, &part).unwrap();
        let model = model_files(&path).unwrap();
        assert_eq!(model.shards.len(), 2);
        assert_eq!(model.facts.data_bytes, 48);
        part.truncate(part.len() - 1);
        std::fs::write(&part_path, part).unwrap();
        assert!(model_files(&path).is_err(), "a truncated continuation must not register");
    }

    #[test]
    fn import_rejects_a_different_executable_in_the_same_slot_and_reimport_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let exe_a = a.join("ninfer-serve.exe");
        let exe_b = b.join("ninfer-serve.exe");
        std::fs::write(&exe_a, b"A").unwrap();
        std::fs::write(&exe_b, b"B").unwrap();
        let adapter = NinferAdapter::new(Library::new(dir.path().join("library")));
        let found_a = found_from_exe(&exe_a, "test").unwrap();
        let found_b = found_from_exe(&exe_b, "test").unwrap();
        let sink = crate::adapter::NoProgress;
        let first = adapter.import(&found_a, &sink).unwrap();
        let again = adapter.import(&found_a, &sink).unwrap();
        assert_eq!(again, first);
        assert!(matches!(adapter.import(&found_b, &sink), Err(Error::ImportConflict(_))));
        assert_eq!(crate::engine_build::installed_from(&first.root).unwrap().server_exe, first.server_exe);
        assert_eq!(std::fs::read(&exe_a).unwrap(), b"A");
        assert_eq!(std::fs::read(&exe_b).unwrap(), b"B");
    }

    #[test]
    fn explicit_import_records_probed_capabilities_for_the_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        std::fs::create_dir_all(&source).unwrap();
        // The fake engine helper answers `--help` with NInfer options when copied under a
        // ninfer-serve*.exe name, proving import runs the selected executable once and stores
        // the answer where the passive catalog lookup can read it.
        let helper = crate::contract::fake::helper_executable();
        if !helper.is_file() {
            return;
        }
        std::fs::copy(&helper, source.join("ninfer-serve-120a.exe")).unwrap();
        let adapter = NinferAdapter::new(Library::new(dir.path().join("library"))).with_scan_dir(source.clone(), "test");
        let found = adapter.discover_existing_readonly().into_iter().find(|f| f.version == "120a").unwrap();
        let imported = adapter.import(&found, &crate::adapter::NoProgress).unwrap();
        let caps = discover_for_build(&imported, false);
        assert!(caps.probed, "import should have recorded the selected executable's --help capabilities");
        assert!(caps.has("--device") && caps.has("--devices"));
        assert!(known_for_build(&imported).is_some());
    }

    #[test]
    fn explicit_devices_use_cuda_ordinals_and_match_the_gpu_plan() {
        let hw = mixed_hardware();
        let adapter = NinferAdapter::new(Library::new(std::env::temp_dir()));
        let p = prepared_with(Tuning { devices: Some(Devices::Cards(vec![1])), ..Default::default() }, Vec::new());
        let caps = full_caps(false);
        let spec = adapter.launch_spec_with(&p, &preset(PresetId::Balanced), &caps, true, true, &hw);
        let plan = device_binding(&hw, &p.options, &caps).2;
        assert_eq!(value_after(&spec.args, "--device").as_deref(), Some("0"), "the second overall card is the first NVIDIA card");
        assert_eq!(plan.effective.indices, [1]);
        assert_eq!(plan.args, ["--device", "0"]);
        assert_eq!(plan.env, [("CUDA_DEVICE_ORDER".into(), "PCI_BUS_ID".into())]);
        assert_eq!(spec.env.get("CUDA_DEVICE_ORDER").map(String::as_str), Some("PCI_BUS_ID"));

        let p = prepared_with(Tuning { devices: Some(Devices::Cards(vec![1, 2])), ..Default::default() }, Vec::new());
        let spec = adapter.launch_spec_with(&p, &preset(PresetId::Balanced), &caps, true, true, &hw);
        let plan = device_binding(&hw, &p.options, &caps).2;
        assert_eq!(value_after(&spec.args, "--devices").as_deref(), Some("0,1"));
        assert_eq!(plan.effective.indices, [1, 2]);
        assert_eq!(plan.args, ["--devices", "0,1"]);
        assert_eq!(plan.env, [("CUDA_DEVICE_ORDER".into(), "PCI_BUS_ID".into())]);
        assert_eq!(spec.env.get("CUDA_DEVICE_ORDER").map(String::as_str), Some("PCI_BUS_ID"));
    }

    #[test]
    fn custom_preset_context_is_kept_when_unchanged() {
        let adapter = NinferAdapter::new(Library::new(std::env::temp_dir()));
        let mut p = prepared_with(Tuning::default(), Vec::new());
        p.options.context = Some(24_576);
        let spec = adapter.launch_spec_with(&p, &preset(PresetId::LongContext), &full_caps(false), true, true, &mixed_hardware());
        assert_eq!(value_after(&spec.args, "--max-context").as_deref(), Some("24576"));
    }

    #[test]
    fn automatic_loading_with_several_gpus_keeps_ninfer_device_choice() {
        let hw = mixed_hardware();
        let adapter = NinferAdapter::new(Library::new(std::env::temp_dir()));
        let p = prepared_with(Tuning::default(), Vec::new());
        let caps = full_caps(false);
        let spec = adapter.launch_spec_with(&p, &preset(PresetId::Balanced), &caps, true, true, &hw);
        let (args, env, plan) = device_binding(&hw, &p.options, &caps);
        assert!(args.is_empty(), "automatic loading leaves the card choice to NInfer: {args:?}");
        assert!(env.is_empty(), "automatic loading binds no CUDA visibility: {env:?}");
        assert!(matches!(plan.supported, crate::gpuplan::Supported::ChoosesItself));
        assert_eq!(plan.assumed.indices, [1], "the assumed default is the first NVIDIA card, not the Intel adapter");
        assert!(!spec.args.iter().any(|a| a == "--device" || a == "--devices"));
        assert!(spec.env.is_empty());
    }

    #[test]
    fn unsupported_multicard_spread_keeps_all_cards_visible_and_is_not_hidden() {
        let hw = mixed_hardware();
        let mut caps = full_caps(false);
        caps.flags.remove("--devices");
        let options = LaunchOptions {
            tuning: Tuning { devices: Some(Devices::Cards(vec![1, 2])), ..Default::default() },
            ..Default::default()
        };
        let (args, env, plan) = device_binding(&hw, &options, &caps);
        assert!(!args.iter().any(|a| a == "--device" || a == "--devices"));
        assert_eq!(env.iter().find(|(k, _)| k == "CUDA_VISIBLE_DEVICES").map(|(_, v)| v.as_str()), Some("0,1"));
        assert!(plan.unknown.is_some());
        assert!(plan.notes.iter().any(|n| n.contains("not collapsed")));
        assert_eq!(plan.assumed.indices, [1, 2], "selected NVIDIA cards stay the estimate/auto-load candidates");
        assert_eq!(plan.estimate_set(&hw).indices, [1, 2]);
    }

    #[test]
    fn explicit_multicard_with_unprobed_capabilities_stays_a_usable_selection_for_autoload() {
        let hw = mixed_hardware();
        let p = prepared_with(Tuning { devices: Some(Devices::Cards(vec![1, 2])), ..Default::default() }, Vec::new());
        // Both an empty capability cache and a probed build without --devices take the
        // CUDA-visibility fallback; neither may leave the assumed card set empty.
        for caps in [Capabilities::default(), {
            let mut c = full_caps(false);
            c.flags.remove("--devices");
            c
        }] {
            let (args, env, plan) = device_binding(&hw, &p.options, &caps);
            assert!(!args.iter().any(|a| a == "--device" || a == "--devices"), "{args:?}");
            let visible = env.iter().find(|(k, _)| k == "CUDA_VISIBLE_DEVICES").map(|(_, v)| v.as_str());
            assert_eq!(visible, Some("0,1"));
            assert_eq!(plan.assumed.indices, [1, 2], "the explicit selection remains the fallback candidate set");
            assert_eq!(plan.estimate_set(&hw).indices, [1, 2]);
            let report = crate::fit::estimate_with(
                EngineId::Ninfer,
                &p.model,
                &p.options,
                PresetId::Balanced,
                Backend::Cuda13,
                &hw,
                &crate::fit::Mode { auto: true, gpus: Some(plan) },
            );
            assert!(!report.message.contains("no graphics card"), "auto-load must not reject the selection as cardless: {report:?}");
        }
    }

    #[test]
    fn explicit_mixed_or_missing_card_selections_are_not_collapsed() {
        let hw = mixed_hardware();
        let caps = full_caps(false);
        for cards in [vec![0, 1], vec![1, 9], vec![0]] {
            let options = LaunchOptions {
                tuning: Tuning { devices: Some(Devices::Cards(cards.clone())), ..Default::default() },
                ..Default::default()
            };
            let (args, env, plan) = device_binding(&hw, &options, &caps);
            assert!(args.is_empty(), "selection {cards:?} must not collapse to a device flag: {args:?}");
            assert!(env.is_empty(), "selection {cards:?} must not collapse to visibility: {env:?}");
            assert!(plan.effective.indices.is_empty(), "selection {cards:?} must not name another physical card: {plan:?}");
            assert!(plan.unknown.is_some(), "selection {cards:?} must be reported as unknown: {plan:?}");
        }
    }

    #[test]
    fn js_and_rust_device_bindings_agree_on_mixed_vendor_hardware() {
        use std::process::Command;

        let hw = mixed_hardware();
        let caps = full_caps(false);
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plinth-desktop/ui/js/ninfercmd.js");
        let script = script.to_string_lossy().replace('\\', "/");
        // The UI receives ordered_gpus (primary first) with engine_index pointing at the probe-order
        // hardware facts, plus virtual display adapters whose engine_index is null.
        let ui_gpus = serde_json::json!([
            { "name": "NVIDIA render", "vendor": "nvidia", "engine_index": 2 },
            { "name": "Intel Arc", "vendor": "intel", "engine_index": 0 },
            { "name": "Virtual display", "vendor": "other", "engine_index": null },
            { "name": "NVIDIA helper", "vendor": "nvidia", "engine_index": 1 }
        ]);
        let js_caps = serde_json::json!({ "probed": true, "flags": ["--device", "--devices"] });
        let node_program = r#"
import { pathToFileURL } from 'node:url';
const mod = await import(pathToFileURL(process.env.NINFER_JS).href);
const input = JSON.parse(process.env.NINFER_INPUT);
console.log(JSON.stringify(mod.ninferDeviceBinding(input.selected, input.gpus, input.caps)));
"#;
        let cases: &[(Vec<usize>, Vec<usize>, Vec<&str>, Vec<(&str, &str)>)] = &[
            (vec![1], vec![1], vec!["--device", "0"], vec![("CUDA_DEVICE_ORDER", "PCI_BUS_ID")]),
            (vec![2], vec![2], vec!["--device", "1"], vec![("CUDA_DEVICE_ORDER", "PCI_BUS_ID")]),
            (vec![1, 2], vec![1, 2], vec!["--devices", "0,1"], vec![("CUDA_DEVICE_ORDER", "PCI_BUS_ID")]),
            (vec![0, 1], vec![], vec![], vec![]),
            (vec![1, 9], vec![], vec![], vec![]),
        ];
        for (selected, physical, expected_args, expected_env) in cases {
            let options = LaunchOptions {
                tuning: Tuning { devices: Some(Devices::Cards(selected.clone())), ..Default::default() },
                ..Default::default()
            };
            let (args, env, plan) = device_binding(&hw, &options, &caps);
            let expected_env: Vec<(String, String)> = expected_env.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect();
            assert_eq!(args, *expected_args, "Rust args for {selected:?}");
            assert_eq!(env, expected_env, "Rust env for {selected:?}");
            assert_eq!(plan.effective.indices, *physical, "Rust physical cards for {selected:?}");

            let input = serde_json::json!({ "selected": selected, "gpus": ui_gpus, "caps": js_caps });
            let output = Command::new("node")
                .args(["--input-type=module", "-e", node_program])
                .env("NINFER_JS", &script)
                .env("NINFER_INPUT", input.to_string())
                .output();
            let Ok(output) = output else { return; };
            assert!(output.status.success(), "node preview failed: {}", String::from_utf8_lossy(&output.stderr));
            let js: serde_json::Value = serde_json::from_slice(&output.stdout).expect("node preview JSON");
            assert_eq!(js["args"], serde_json::json!(expected_args), "JS args for {selected:?}");
            assert_eq!(js["env"], serde_json::json!(expected_env), "JS env for {selected:?}");
        }
    }
}