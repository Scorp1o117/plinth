//! Prepare = check, download or reuse, convert, launch. The plan comes from a live probe (exact file names, sizes and
//! SHA-256), the download from plinth-runtime, the engine from plinth-engines. Progress goes out as `task://progress`.

mod space;

use super::{
    engine,
    errors::{self, err, m, mp, UiErr, OPEN_LOGS},
    guard::{self, Big},
    qeng,
    hubmap, native_hub,
    hw::{engine_facts, free_bytes_for},
    library::find_model_path,
    state::{gb, gib, now_ms, App, PlanRec, TaskCtl},
};
use plinth_core::msg::{Code, Coded};
use plinth_hub::probe::Variant;
use plinth_hub::{plan as hubplan, registry::RepoApi, RepoSource};
use plinth_runtime::{
    progress::FnSink, DownloadHandle, DownloadPlacement, DownloadRequest, Downloader, DownloaderConfig, Library, TaskProgress, TaskState,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager};

pub fn ev(h: &AppHandle, task: &str, step: &str, state: &str, extra: Value) {
    let mut p = json!({ "task_id": task, "kind": "prepare", "step": step, "state": state, "ts_ms": now_ms() });
    if let (Some(o), Some(e)) = (p.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            o.insert(k.clone(), v.clone());
        }
    }
    // A page that reloaded has no run state of its own any more: the latest event of each step is kept next to the task
    // (issue #130), so `task_active` can hand the run back. Tasks this build never tracked (engine, MTP) just miss.
    if let Some(app) = h.try_state::<std::sync::Arc<App>>() {
        app.note_run_step(task, &p);
    }
    let _ = h.emit("task://progress", p);
}

pub(super) fn ev_err(h: &AppHandle, task: &str, step: &str, u: &UiErr) {
    ev(h, task, step, "error", json!({ "error": u.json(), "message": u.coded.to_json() }));
}

// A plan can outlive its approval. Recheck at the write, in the same lock
// order as Settings and Storage. A download to the current root needs no switch.
async fn remember_plan_library(app: &Arc<App>, root: &Path) -> Result<(), UiErr> {
    if app.settings().active_library.as_deref() == Some(root) {
        return Ok(());
    }
    let Some(_change) = super::audio_hosts::begin_audio_library_change(app).await else {
        let current = app.library_root().await;
        if plinth_runtime::library::resolved_display(&current) == plinth_runtime::library::resolved_display(root) {
            return Ok(());
        }
        return Err(errors::ui(Code::LibMoveBlockedRunning, &[], &[]));
    };
    let root = root.to_path_buf();
    app.change_settings(move |s| s.active_library = Some(root))
        .await
        .map_err(|e| errors::from_runtime(&e))
}

fn pick_variant<'a>(variants: &'a [Variant], file: &str, recommended: Option<&str>) -> Option<&'a Variant> {
    let f = file.to_ascii_lowercase();
    let ok = |v: &&Variant| v.complete && !v.files.is_empty();
    if !f.is_empty() {
        if let Some(v) = variants.iter().filter(ok).find(|v| {
            v.id.eq_ignore_ascii_case(file)
                || v.files.iter().any(|x| x.path.eq_ignore_ascii_case(file) || x.path.rsplit('/').next().map(|n| n.eq_ignore_ascii_case(file)).unwrap_or(false))
                || v.quant.as_deref().map(|q| q.eq_ignore_ascii_case(file)).unwrap_or(false)
        }) {
            return Some(v);
        }
    }
    recommended.and_then(|r| variants.iter().filter(ok).find(|v| v.id == r)).or_else(|| variants.iter().find(ok))
}

pub(super) fn gguf_selection<'a>(rep: &'a plinth_hub::ProbeReport, file: &str, pinned: bool) -> Result<(&'a Variant, String), String> {
    if pinned {
        if !plinth_hub::probe::is_commit(&rep.revision) {
            return Err(errors::from_hub(&plinth_hub::HubError::Input(format!("Hugging Face did not resolve {} to a commit", rep.revision))));
        }
        let v = rep.variants.iter().find(|v| v.complete && (v.id == file || v.files.iter().any(|f| f.path == file)))
            .ok_or_else(|| err(Code::FileNotFound, &[("file", json!(file))]))?;
        return Ok((v, rep.revision.clone()));
    }
    let v = pick_variant(&rep.variants, file, rep.recommended_variant.as_deref()).ok_or_else(|| err(Code::PlanNoComplete, &[]))?;
    Ok((v, "main".into()))
}

pub struct PlanReq {
    pub repo: String,
    pub file: Option<String>,
    pub engine: Option<String>,
    pub library_root: Option<String>,
    pub revision: Option<String>,
    pub smart_source_commit: Option<String>,
    /// `huggingface` / `modelscope` from the screen, when the chosen card names its registry. A
    /// `modelscope:` or `modelrepo:` address in `repo` does the same without this field.
    pub source: Option<String>,
    /// The exact library file id the person picked (`owner/repo/<folder>/<file>`), when the selection
    /// carries one. It names the row that must be prepared and never falls back to another folder.
    pub library_id: Option<String>,
    /// Set only by the explicit "download the projector" action: a missing published vision projector
    /// joins the run's fetch list only when the person chose that offer, never silently.
    pub download_projector: bool,
}

/// Which registry supplies each file of a plan, and whether a fallback happened.
struct PlanSources {
    authority: RepoSource,
    endpoint: String,
    explicit: bool,
    /// The plan may not fall back to the other registry (an address or an explicit source named one).
    locked: bool,
    automatic_commit: Option<String>,
    origins: HashMap<String, hubplan::FileOrigin>,
    notes: Vec<Value>,
}

fn repo_source(kind: plinth_runtime::download::DownloadSourceKind) -> RepoSource {
    match kind {
        plinth_runtime::download::DownloadSourceKind::HuggingFace => RepoSource::HuggingFace,
        plinth_runtime::download::DownloadSourceKind::ModelScope => RepoSource::ModelScope,
    }
}

/// Build the per-file source map for a plan. The authority is the registry the report came from;
/// the other registry's listing is read when the settings' order names it, and `plinth_hub::plan`
/// refuses any file whose size or SHA-256 disagrees. A failed secondary listing is not an error:
/// the authority still supplies every file, with the reason recorded.
async fn plan_sources(app: &Arc<App>, rep: &plinth_hub::ProbeReport, explicit: Option<RepoSource>, address_named: bool) -> PlanSources {
    let settings = app.settings();
    let authority = rep.source;
    let mut order: Vec<(RepoSource, String)> = settings
        .source_plan()
        .iter()
        .map(|e| (repo_source(e.kind), e.endpoint.clone()))
        .collect();
    if !order.iter().any(|(k, _)| *k == authority) {
        order.insert(0, (authority, rep.endpoint.clone()));
    }
    // A smart plan checks the peer only after local reuse, under the same deadline as its samples.
    // The authority's commit does not name a revision on the other registry.
    let defer_peer = settings.smart_source && settings.source_order.kinds().len() == 2;
    let mut listings: Vec<hubplan::SourceListing> = Vec::new();
    let mut unavailable: Vec<(RepoSource, String)> = Vec::new();
    let mut seen: Vec<RepoSource> = vec![authority];
    for (kind, _base) in order.clone() {
        if defer_peer || address_named || seen.contains(&kind) {
            continue;
        }
        seen.push(kind);
        let listed: std::result::Result<(Vec<plinth_hub::repo::RepoFile>, String), String> = match kind {
            RepoSource::HuggingFace => match app.hub_client() {
                Ok(c) => {
                    let c: std::sync::Arc<dyn RepoApi> = c;
                    c.list_files(&rep.repo, &rep.revision).await.map_err(|e| e.to_string())
                }
                Err(e) => Err(e),
            },
            RepoSource::ModelScope => match app.ms_client() {
                Ok(c) => {
                    let c: std::sync::Arc<dyn RepoApi> = c;
                    c.list_files(&rep.repo, &rep.revision).await.map_err(|e| e.to_string())
                }
                Err(e) => Err(e),
            },
        };
        match listed {
            Ok((files, endpoint)) if !files.is_empty() => {
                listings.push(hubplan::SourceListing::new(kind, endpoint, files));
            }
            Ok(_) => unavailable.push((kind, "listing_empty".into())),
            Err(e) => unavailable.push((kind, format!("listing_failed: {e}"))),
        }
    }
    let authority_listing = hubplan::SourceListing::new(authority, rep.endpoint.clone(), rep.repo_files.clone());
    let chosen = hubplan::assign_file_sources(&authority_listing, &listings, &order);
    let mut notes: std::collections::BTreeMap<String, (usize, Value)> = std::collections::BTreeMap::new();
    for o in &chosen {
        for f in &o.fallbacks {
            let key = format!("{}>{}:{}", f.from.as_str(), f.to.as_str(), f.reason);
            let e = notes.entry(key).or_insert_with(|| {
                (0, json!({ "from": f.from.as_str(), "to": f.to.as_str(), "reason": f.reason, "files": 0 }))
            });
            e.0 += 1;
            e.1["files"] = json!(e.0);
        }
    }
    // A registry the order names but that could not be listed at all (its repo is absent, the
    // revision differs, or the network refused) is named once, not left as a silent absence.
    for (kind, reason) in unavailable {
        let key = format!("{}>{}:{}", kind.as_str(), authority.as_str(), reason);
        notes.entry(key).or_insert_with(|| {
            (0, json!({ "from": kind.as_str(), "to": authority.as_str(), "reason": reason, "files": 0 }))
        });
    }
    PlanSources {
        authority,
        endpoint: rep.endpoint.clone(),
        explicit: explicit == Some(authority),
        locked: address_named || explicit.is_some(),
        automatic_commit: (settings.smart_source && explicit.is_none() && !address_named && rep.info.gated.is_none()
            && rep.info.private != Some(true) && plinth_hub::probe::is_commit(&rep.revision))
            .then(|| rep.revision.clone()),
        origins: chosen.into_iter().map(|o| (o.path.clone(), o)).collect(),
        notes: notes.into_values().map(|(_, v)| v).collect(),
    }
}

/// Resolve the exact library row when an exact-row llama.cpp plan starts: the same row id and launch identity
/// the public plan selected, held fresh and never substituted by another folder, import, or Hub revision.
pub(super) fn resolve_exact_plan_row(root: &Path, repo: &str, file: &str, library_id: &str) -> Option<(String, String)> {
    let choice = super::library::resolve_listed_model_file(root, repo, None, file, library_id, super::library::ShardCheck::Fresh)?;
    Some(match choice.launch_target(repo) {
        Some((file, id)) => (file.to_string(), id),
        None => (choice.file.clone(), library_id.to_string()),
    })
}

/// Read a local GGUF shard's full header in growing windows (same 256 MiB cap as the Hub reader).
fn read_local_gguf_header(path: &Path) -> Option<plinth_hub::gguf::GgufHeader> {
    use std::io::Read;
    let meta = std::fs::metadata(path).ok()?;
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf: Vec<u8> = Vec::new();
    let mut window: u64 = 1 << 20;
    let cap: u64 = 256 << 20;
    loop {
        let want = window.min(meta.len());
        while (buf.len() as u64) < want {
            let take = (want - buf.len() as u64).min(1 << 20) as usize;
            let start = buf.len();
            buf.resize(start + take, 0);
            let n = file.read(&mut buf[start..]).ok()?;
            buf.truncate(start + n);
            if n == 0 { break; }
        }
        match plinth_hub::gguf::parse_header(&buf, Some(meta.len())) {
            Ok(plinth_hub::gguf::ParseOutcome::Done(header)) => return Some(header),
            Ok(plinth_hub::gguf::ParseOutcome::NeedMore(needed)) => {
                if buf.len() as u64 >= meta.len() || window >= cap { return None; }
                window = (window * 2).max(needed.min(cap)).min(cap);
            }
            Err(_) => return None,
        }
        if buf.len() as u64 >= meta.len() { return None; }
    }
}

/// The UI verdict shape for an exact local llama.cpp row, from its real GGUF metadata and the effective
/// hardware. Only a structurally impossible kind is refused; insufficient estimates and unverified
/// architectures remain attemptable warnings.
fn exact_row_verdict(
    arch: &str,
    plan: Option<&plinth_hub::estimate::Plan>,
    total_layers: u32,
    file_bytes: u64,
    hw: &plinth_hub::estimate::Hardware,
) -> Result<Value, String> {
    use plinth_hub::compat::{LlamaCppBuild, ModelKind, Verdict};
    use plinth_hub::estimate::Offload;
    const LEVELS: [&str; 4] = ["smooth", "slow", "insufficient", "unsupported"];
    let build = LlamaCppBuild::pinned();
    let compat = plinth_hub::compat::judge_llama_cpp(arch, plan, None);
    if matches!(compat.verdict, Verdict::Unsupported { .. }) {
        return Err(err(Code::PlanUnsupported, &[]));
    }
    let kind = build.kind_of(arch);
    let verified = compat.verified;
    let mk = |level: usize, reason: Coded| {
        let p = plan;
        let mut v = json!({
            "level": LEVELS[level], "reason": reason.to_json(),
            "vram_gb": p.map(|p| gib(p.vram_bytes)).unwrap_or(0.0), "ram_gb": p.map(|p| gib(p.ram_bytes)).unwrap_or(0.0),
            "disk_gb": gb(file_bytes), "ctx": p.map(|p| p.context).unwrap_or(0),
            "engine": if level == 3 { "" } else { "llama_cpp" },
            "engine_note": if level == 3 { Value::Null } else if verified { Coded::new(Code::VerdictEngineVerified).with("tag", build.tag.clone()).to_json() } else { Coded::new(Code::VerdictEngineEstimated).with("tag", build.tag.clone()).to_json() },
            "verified": verified, "estimate": !verified,
            "gpu_layers": Value::Null, "total_layers": total_layers, "cpu_moe": false,
        });
        if level == 1 && (p.is_none() || !build.supports(arch) || matches!(kind, ModelKind::Embedding)) {
            v["level_label"] = json!("unverified");
        }
        if let Some(p) = p {
            match p.offload {
                Offload::GpuLayers { gpu_layers, total_layers } => {
                    v["gpu_layers"] = json!(gpu_layers);
                    v["total_layers"] = json!(total_layers);
                }
                Offload::CpuMoe { total_layers, .. } => {
                    v["cpu_moe"] = json!(true);
                    v["total_layers"] = json!(total_layers);
                }
                _ => {}
            }
        }
        v
    };
    if !build.supports(arch) {
        return Ok(mk(1, Coded::new(Code::VerdictArchUnsupported).with("arch", arch).with("tag", build.tag.clone())));
    }
    match kind {
        ModelKind::Chat => {}
        ModelKind::Embedding => return Ok(mk(1, Coded::new(Code::VerdictEmbedding))),
        _ => return Err(err(Code::PlanUnsupported, &[])),
    }
    let Some(p) = plan else { return Ok(mk(1, Coded::new(Code::VerdictNoEstimate))); };
    if !p.fits {
        return Ok(mk(2, Coded::new(Code::VerdictNotFit)
            .with("vram", p.vram_bytes).with("ram", p.ram_bytes)
            .with("have_vram", hw.vram_bytes).with("have_ram", hw.ram_bytes)));
    }
    Ok(match p.offload {
        Offload::FullGpu => mk(0, Coded::new(Code::VerdictFullGpu)),
        Offload::CpuMoe { cpu_moe_layers, total_layers } => mk(1, Coded::new(Code::VerdictMoe).with("cpu_moe_layers", cpu_moe_layers).with("total_layers", total_layers)),
        Offload::GpuLayers { gpu_layers, total_layers } => mk(1, Coded::new(Code::VerdictPartial).with("gpu_layers", gpu_layers).with("total_layers", total_layers)),
        Offload::CpuOnly => mk(1, Coded::new(Code::VerdictCpuOnly)),
    })
}

/// Judge an exact local llama.cpp row from the selected row's own header and the effective hardware (no Hub probe,
/// no revision substitution). A read or shape failure is unverified, never a guessed smooth or a name-based ban.
fn exact_row_compat(path: &Path, hw: &plinth_runtime::HardwareProfile) -> Result<Value, String> {
    use plinth_hub::compat::LlamaCppBuild;
    use plinth_hub::estimate::{Estimator, ModelShape, WeightProfile};
    let model_files = plinth_engines::ModelFiles::from_gguf(path).ok();
    let facts_arch = model_files.as_ref().and_then(|m| m.facts.architecture.clone());
    let total_bytes = model_files.as_ref().map(|m| m.total_bytes).unwrap_or_else(|| std::fs::metadata(path).map(|m| m.len()).unwrap_or(0));
    let header = read_local_gguf_header(path);
    let arch = header.as_ref().and_then(|h| h.architecture().map(str::to_owned)).or(facts_arch).filter(|a| !a.is_empty()).unwrap_or_else(|| "(unknown)".into());
    let hub_hw = super::hw::hub_hardware(hw);
    let mut total_layers = 0u32;
    let mut plan = None;
    if let Some(h) = &header {
        total_layers = h.arch_u64("block_count").unwrap_or(0) as u32;
        let traits = LlamaCppBuild::pinned().traits(&arch);
        if let Ok(shape) = ModelShape::from_gguf(h, &traits) {
            total_layers = shape.n_layer;
            let complete = model_files.as_ref().map(|m| m.shards.len() == 1).unwrap_or(true);
            let weights = WeightProfile::from_tensors(&h.tensors, shape.n_layer, total_bytes, complete);
            plan = Some(Estimator::new(&shape, &weights, &hub_hw).recommend().plan);
        }
    }
    exact_row_verdict(&arch, plan.as_ref(), total_layers, total_bytes, &hub_hw)
}

struct CachedProjector {
    file: String,
    bytes: u64,
    sha256: Option<String>,
    source: RepoSource,
    endpoint: String,
}

/// Split one probe cache key (`owner/name@revision#registry`, or `owner/name#auto` for main)
/// into its repository, requested revision and requested registry. The registry is part of the
/// cached report's identity, not an ignorable suffix: a foreign-registry report must never supply
/// a projector for another registry's local row.
fn probe_cache_key_parts(key: &str) -> Option<(&str, &str, Option<RepoSource>)> {
    let (left, source) = key.rsplit_once('#')?;
    let (repo, revision) = left.split_once('@').unwrap_or((left, "main"));
    let source = if source.eq_ignore_ascii_case("auto") {
        None
    } else {
        Some(RepoSource::parse(source)?)
    };
    Some((repo, revision, source))
}

/// A named branch/tag revision in the row folder must match the cached probe's named revision
/// exactly (case-sensitive). Only 40-hex commit ids compare with hash semantics (case-insensitive),
/// including a resolved registry commit that matches a commit folder.
fn projector_revision_matches(folder: &str, key_rev: &str, rep: &plinth_hub::ProbeReport) -> bool {
    let same_identity = |candidate: &str| {
        if plinth_hub::probe::is_commit(folder) && plinth_hub::probe::is_commit(candidate) {
            candidate.eq_ignore_ascii_case(folder)
        } else {
            candidate == folder
        }
    };
    if same_identity(key_rev) || same_identity(&rep.revision) { return true; }
    plinth_hub::probe::is_commit(folder)
        && rep.resolved_sha.as_deref().is_some_and(|sha| {
            plinth_hub::probe::is_commit(sha) && sha.eq_ignore_ascii_case(folder)
        })
}

/// The published projector from a cached probe for the same repository, exact row folder and known
/// registry. A non-main row never borrows a cached `main` report, a Hugging Face/unknown-sourced row
/// never borrows a ModelScope report, and missing/ambiguous cache metadata means no fabricated entry.
/// The matched report's own registry and endpoint are returned so links and the downloader use the
/// registry that actually listed the projector.
fn cached_exact_row_projector(app: &Arc<App>, repo: &str, folder: &str, requested: Option<RepoSource>) -> Option<CachedProjector> {
    let probes = app.probes.lock().unwrap();
    let mut best: Option<(std::time::Instant, String, CachedProjector)> = None;
    for (key, (at, rep, _ms)) in probes.iter() {
        if !rep.repo.eq_ignore_ascii_case(repo) { continue; }
        let Some((key_repo, key_rev, key_source)) = probe_cache_key_parts(key) else { continue };
        if !key_repo.eq_ignore_ascii_case(repo) { continue; }
        if key_source.is_some_and(|k| k != rep.source) { continue; }
        if !projector_revision_matches(folder, key_rev, rep) { continue; }
        let matched_source = match requested {
            Some(want) => {
                if rep.source != want || key_source.is_some_and(|k| k != want) { continue; }
                want
            }
            None => {
                // A legacy selection without a stored registry follows the default Hugging Face
                // authority; an explicit ModelScope report with no matching selection is omitted
                // instead of being mislabelled as Hugging Face.
                if rep.source != RepoSource::HuggingFace || key_source.is_some_and(|k| k != RepoSource::HuggingFace) { continue; }
                RepoSource::HuggingFace
            }
        };
        let Some(f) = rep.mmproj.first().and_then(|g| g.files.first()) else { continue };
        if f.path.is_empty() { continue; }
        let candidate = CachedProjector {
            file: f.path.clone(), bytes: f.size, sha256: f.sha256.clone(),
            source: matched_source, endpoint: rep.endpoint.clone(),
        };
        let take = match &best {
            None => true,
            Some((best_at, best_key, _)) => *at > *best_at || (*at == *best_at && key < best_key),
        };
        if take { best = Some((*at, key.clone(), candidate)); }
    }
    best.map(|(_, _, projector)| projector)
}

/// Snapshot the actual files `ModelFiles::from_gguf` pairs for a local/exact plan: their row-relative
/// file name, absolute path, size and content digest. This is the content the plan approves and the
/// start rechecks; a later substitution (renamed first shard beside a changed canonical copy, a changed
/// later shard, or a changed extension-case selection) is refused before any healthy backend is stopped.
fn resolved_shard_rows(root: &Path, repo: &str, revision: &str, first_path: &Path) -> Option<Vec<Value>> {
    let shards = match plinth_engines::ModelFiles::from_gguf(first_path) {
        Ok(m) if !m.shards.is_empty() => m.shards,
        _ => vec![first_path.to_path_buf()],
    };
    let row_root = root.join("models").join(repo).join(revision);
    let mut out = Vec::with_capacity(shards.len());
    for path in shards {
        let file = path
            .strip_prefix(&row_root)
            .ok()
            .map(|p| p.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"))
            .or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned()))?;
        let size = std::fs::metadata(&path).ok()?.len();
        let sha256 = super::instance_adopt::digest_for_path(root, &path)?;
        out.push(json!({
            "file": file,
            "path": path.to_string_lossy(),
            "size": size,
            "sha256": sha256,
        }));
    }
    Some(out)
}

/// Build a llama.cpp plan for an explicit existing library row without probing or substituting Hub `main`.
/// The selected row's own revision, file path, launch identity, metadata, hardware judgment and saved
/// configuration are carried by the plan.
async fn plan_exact_llama_cpp(
    app: &Arc<App>,
    req: &PlanReq,
    root: &Path,
    facts: &plinth_engines::HardwareFacts,
    hw: &Arc<plinth_runtime::HardwareProfile>,
) -> Result<Value, String> {
    let file = req.file.clone().unwrap_or_default();
    let id = req.library_id.as_deref().map(str::trim).filter(|id| !id.is_empty()).map(str::to_owned)
        .ok_or_else(|| err(Code::PlanNeedsFiles, &[("engine", json!("llama.cpp"))]))?;
    let (r2, repo2, file2, id2) = (root.to_path_buf(), req.repo.clone(), file, id.clone());
    let choice = tokio::task::spawn_blocking(move || {
        super::library::resolve_listed_model_file(&r2, &repo2, None, &file2, &id2, super::library::ShardCheck::CachedOrFresh)
    })
    .await
    .map_err(|e| e.to_string())?;
    let choice = match choice {
        Some(c) => c,
        None => {
            let (r3, repo3, file3, id3) = (root.to_path_buf(), req.repo.clone(), req.file.clone().unwrap_or_default(), id.clone());
            let missing = tokio::task::spawn_blocking(move || super::library::listed_split_missing(&r3, &repo3, &file3, &id3))
                .await
                .map_err(|e| e.to_string())?;
            if let Some(e) = missing {
                return Err(errors::from_engines(&e).plain());
            }
            return Err(err(Code::PlanNeedsFiles, &[("engine", json!("llama.cpp"))]));
        }
    };
    let (file_name, selected_id) = match choice.launch_target(&req.repo) {
        Some((file, id)) => (file.to_string(), id),
        None => (choice.file.clone(), id),
    };
    let size = std::fs::metadata(&choice.path).map_err(|e| e.to_string())?.len();
    let revision = choice.revision.clone();
    let resolved_shards = {
        let (r, repo, rev, path) = (root.to_path_buf(), req.repo.clone(), revision.clone(), choice.path.clone());
        tokio::task::spawn_blocking(move || resolved_shard_rows(&r, &repo, &rev, &path)).await.ok().flatten()
    };
    let verdict = {
        let (p, h) = (choice.path.clone(), hw.clone());
        tokio::task::spawn_blocking(move || exact_row_compat(&p, &h)).await.map_err(|e| e.to_string())??
    };
    // The published projector can only come from trusted cached probe metadata for this same row folder
    // and known registry/revision; there is no Hub main fallback here. A missing projector is offered for
    // download, never fetched silently, and the matched registry/endpoint travels into the plan.
    let requested_source = req.source.as_deref().and_then(RepoSource::parse);
    let local_mm = plinth_engines::vision::multimodal_state(&choice.path, None);
    let mut mm_state = serde_json::to_value(&local_mm).unwrap_or(Value::Null);
    let published_projector = cached_exact_row_projector(app, &req.repo, &choice.revision, requested_source);
    let mut projector_entry: Option<(String, u64, Option<String>)> = None;
    if let Some(projector) = &published_projector {
        mm_state["understands_images"] = json!(true);
        if local_mm.projector_present {
            mm_state["projector_present"] = json!(true);
            mm_state["projector_fetchable"] = json!(false);
        } else {
            mm_state["projector_present"] = json!(false);
            mm_state["projector_fetchable"] = json!(true);
            projector_entry = Some((projector.file.clone(), projector.bytes, projector.sha256.clone()));
        }
    }
    let plan_source = published_projector.as_ref().map(|p| p.source).or(requested_source).unwrap_or(RepoSource::HuggingFace);
    let plan_endpoint = if let Some(projector) = &published_projector {
        projector.endpoint.clone()
    } else {
        app.settings().source_plan().into_iter().find(|ep| ep.kind.as_str() == plan_source.as_str()).map(|ep| ep.endpoint).unwrap_or_default()
    };
    let source_explicit = requested_source.is_some();
    let source_locked = source_explicit;
    let card = json!({
        "multimodal": mm_state,
        "projector_file": projector_entry.as_ref().map(|p| p.0.clone()).unwrap_or_default(),
        "projector_bytes": projector_entry.as_ref().map(|p| p.1).unwrap_or(0),
        "projector_sha256": projector_entry.as_ref().and_then(|p| p.2.clone()),
    });
    let weights_files = vec![(file_name.clone(), size, None::<String>)];
    let all_files = with_projector_file(weights_files, &card);
    let projector_missing = all_files.len() > 1;
    // Only the explicit projector action (or a projector already present locally) puts the projector in
    // the run's fetch list; the default plan still exposes the published entry as an offer.
    let files: Vec<(String, u64, Option<String>)> = if projector_missing && !req.download_projector {
        all_files.iter().take(1).cloned().collect()
    } else {
        all_files.clone()
    };
    let bi = {
        let (a, r, f) = (app.clone(), root.to_path_buf(), facts.clone());
        tokio::task::spawn_blocking(move || engine::build_info(&a, &r, &f)).await.map_err(|e| e.to_string())?
    };
    let engine_dl = if bi.installed || bi.found_existing.is_some() { 0 } else { bi.size_mb.saturating_mul(1_000_000) };
    let local_flags: Vec<bool> = files.iter().enumerate().map(|(i, _)| i == 0 || !projector_missing).collect();
    let space = space::plan_with_reuse(root, &req.repo, &revision, &files, None, engine_dl, Some(&local_flags));
    let (dl_bytes, reuse_bytes) = (space.fetch, space.reuse);
    let free = space.volumes[0].free;
    let mut problems: Vec<_> = space.problem().into_iter().collect();
    let big = Big { download_bytes: dl_bytes.saturating_add(engine_dl), write_bytes: 0, target: root.to_path_buf(), ledger_root: root.to_path_buf(), free_bytes: free };
    if let Some(r) = big.refused() { problems.push(r); }
    let problems: Vec<Value> = problems.iter().map(|c| c.to_json()).collect();
    let downloads: Vec<Value> = all_files.iter().enumerate().map(|(i, (name, bytes, _))| {
        let reused = i == 0 || !projector_missing;
        json!({
            "name": name, "size_gb": gb(*bytes), "reuse": reused,
            "source": plan_source.as_str(), "source_endpoint": plan_endpoint.clone(),
            "identity": plan_source.as_str(), "fallback": Value::Null,
        })
    }).collect();
    let source = source_fields(app, false);
    let multimodal = multimodal_state_for_plan(&card, &downloads);
    let id_s = app.next_id("plan");
    let name = req.repo.rsplit('/').next().unwrap_or(&req.repo).to_string();
    let quant = plinth_runtime::library::guess_quant(&name, &[choice.path.clone()]).unwrap_or_default();
    let mut pj = json!({
        "id": id_s, "repo": req.repo, "name": name, "file": file_name, "quant": quant,
        "engine": "llama_cpp", "engine_name": "llama.cpp", "revision": revision,
        "library_root": root.to_string_lossy(), "source_exact_row": true, "library_id": selected_id,
    });
    if let Some(shards) = &resolved_shards {
        if let Some(first) = shards.first() {
            pj["resolved_path"] = first["path"].clone();
            pj["resolved_sha256"] = first["sha256"].clone();
        }
        pj["resolved_shards"] = json!(shards);
    }
    pj["source_order"] = source["source_order"].clone();
    pj["source_plan"] = source["source_plan"].clone();
    pj["source_authority"] = json!(plan_source.as_str());
    pj["source_authority_endpoint"] = json!(plan_endpoint);
    pj["source_explicit"] = json!(source_explicit);
    pj["source_locked"] = json!(source_locked);
    pj["smart_source_commit"] = Value::Null;
    pj["source_notes"] = json!([]);
    pj["downloads"] = json!(downloads);
    pj["download_gb"] = json!(gb(dl_bytes));
    pj["reuse_gb"] = json!(gb(reuse_bytes));
    pj["space"] = json!(space);
    pj["disk_needed_gb"] = json!(gb(space.volumes[0].peak));
    pj["free_gb"] = json!(free.map(gb));
    pj["ok"] = json!(problems.is_empty());
    pj["problems"] = json!(problems);
    pj["needs_convert"] = json!(false);
    pj["verdict"] = verdict;
    pj["confirm"] = big.json();
    pj["projector_download"] = json!(req.download_projector);
    pj["multimodal"] = multimodal.clone();
    pj["run_vision"] = plan_run_vision(&multimodal);
    pj["engine_install"] = json!({ "needed": !bi.installed, "label": bi.label, "size_mb": bi.size_mb });
    pj["engine_order"] = json!(["llama_cpp"]);
    pj["engine_default"] = json!("llama_cpp");
    pj["steps"] = json!([
        { "key": "check", "label_key": "prepare.step.check", "detail": m(Code::PlanStepCheck) },
        { "key": "download", "label_key": "prepare.step.download", "detail": if dl_bytes == 0 { m(Code::PlanStepDlReuse) } else { mp(Code::PlanStepDownload, &[("size", json!(dl_bytes))]) } },
        { "key": "convert", "label_key": "prepare.step.convert", "detail": m(Code::PlanStepNoConvert) },
        { "key": "launch", "label_key": "prepare.step.launch", "detail": m(Code::PlanStepLaunch) },
    ]);
    app.plans.lock().unwrap().insert(id_s.clone(), PlanRec { id: id_s, repo: req.repo.clone(), revision, file_label: file_name, engine: "llama_cpp".into(), library_root: root.to_path_buf(), files, json: pj.clone() });
    Ok(pj)
}

pub async fn plan(app: &Arc<App>, h: &AppHandle, req: PlanReq) -> Result<Value, String> {
    plan_inner(app, h, req, None).await
}

pub async fn plan_with_build(app: &Arc<App>, h: &AppHandle, req: PlanReq, build: Option<String>) -> Result<Value, String> {
    plan_inner(app, h, req, build.as_deref()).await
}

async fn plan_inner(app: &Arc<App>, h: &AppHandle, mut req: PlanReq, selected_build: Option<&str>) -> Result<Value, String> {
    if let Some(e) = req.engine.as_deref().filter(|e| !e.is_empty() && *e != "llama_cpp" && qeng::engine_id(e).filter(|i| qeng::Q4.contains(i)).is_none()) {
        return Err(err(Code::PlanUnknownEngine, &[("engine", json!(e))]));
    }
    let hw = app.refresh_hardware().await;
    let root: PathBuf = match req.library_root.as_deref().filter(|r| !r.is_empty()) {
        Some(r) => PathBuf::from(r),
        None => app.library_root().await,
    };
    let facts = engine_facts(&hw);
    // The address decides the registry before anything is probed: `modelscope:owner/name`, a
    // modelscope.cn page or `modelrepo:` is ModelScope; a bare id is resolved by the settings, with
    // Hugging Face as the identity authority. An invalid address is refused, never guessed at.
    let mut address_named = false;
    if !req.repo.starts_with("local/") {
        let address = plinth_hub::parse_repo_address(&req.repo)
            .map_err(|e| errors::coded_string(&Coded::new(Code::HubInput).with("detail", e)))?;
        let asked = match req.source.as_deref().map(RepoSource::parse) {
            Some(Some(s)) => Some(s),
            Some(None) => return Err(errors::coded_string(&Coded::new(Code::HubInput).with("detail", format!("{:?} is not a model source (huggingface or modelscope)", req.source)))),
            None => None,
        };
        let explicit = asked.or(address.source);
        address_named = address.source.is_some() || asked.is_some_and(|s| s == RepoSource::ModelScope);
        req.source = explicit.map(|s| s.as_str().to_string());
        req.repo = address.repo;
        if req.revision.is_none() && address.revision != "main" {
            req.revision = Some(address.revision);
        }
    }
    // A downloaded Hub pack can be prepared offline; a pinned selection requires its own commit.
    if let Some(file) = req.file.as_deref() {
        if let Some(id) = native_hub::engine(file) {
            check_pack_engine(&req, id, file)?;
            let existing = match req.revision.as_deref() {
                Some(revision) => native_hub::ready_path(&root, &req.repo, revision, file),
                None => find_model_path(&root, &req.repo, file),
            };
            if existing.is_some() {
                return plan_q4_with_build(app, h, &req, id, &hw, &root, file.to_string(), id.label().into(), Value::Null, selected_build).await;
            }
        }
    }
    // An explicit library row selected for llama.cpp is a local row, not a Hub branch: resolve the exact row (and
    // refuse a deleted one) instead of planning Hub main or a matching import.
    let exact_row = req.library_id.as_deref().map(str::trim).is_some_and(|id| !id.is_empty());
    if exact_row && !req.repo.starts_with("local/") && req.revision.is_none() && req.engine.as_deref() == Some("llama_cpp") {
        return plan_exact_llama_cpp(app, &req, &root, &facts, &hw).await;
    }
    let mut local_selected_id: Option<String> = None;
    let mut local_resolved_shards: Option<Vec<Value>> = None;
    let (name, quant, files, verdict, revision, card, source_info) = if req.repo.starts_with("local/") {
        let card = super::library::local_card(app, &req.repo).await?;
        let card_first = card["files"][0]["name"].as_str().unwrap_or("").to_string();
        // Resolve the selected local row through the #364 listed-row resolver (nested/mixed shards,
        // exact ids and explicit file choices), preferring the card's real model when no file was
        // named instead of mistaking a companion (e.g. a PLE table) listed first for the model.
        let explicit_file = req.file.clone().filter(|f| !f.trim().is_empty());
        let explicit_id = req.library_id.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        let requested = explicit_file
            .clone()
            .or_else(|| explicit_id.as_deref().and_then(super::instance_adopt::parse_row_id).map(|(_, _, file, _)| file));
        let requested_engine = req.engine.as_deref().filter(|e| !e.is_empty()).map(str::to_string)
            .or_else(|| card["engine_default"].as_str().map(str::to_string));
        let allow_missing_last = requested_engine.as_deref().and_then(qeng::engine_id) == Some(plinth_engines::EngineId::Strata);
        let explicit_file_named = explicit_file.is_some();
        let (r2, repo2, req_file, req_id) = (root.clone(), req.repo.clone(), requested.clone(), explicit_id.clone());
        let choice = tokio::task::spawn_blocking(move || match req_id {
            Some(id) if allow_missing_last => super::library::resolve_listed_model_file_allowing_missing_last(&r2, &repo2, None, req_file.as_deref().unwrap_or(""), &id, super::library::ShardCheck::CachedOrFresh),
            Some(id) => super::library::resolve_listed_model_file(&r2, &repo2, None, req_file.as_deref().unwrap_or(""), &id, super::library::ShardCheck::CachedOrFresh),
            None if explicit_file_named => super::library::resolve_named_local_file(&r2, &repo2, req_file.as_deref().unwrap_or("")),
            None => super::library::resolve_model_file(&r2, &repo2, None, req_file.as_deref().unwrap_or(""), false),
        })
        .await
        .map_err(|e| e.to_string())?;
        let Some(choice) = choice else {
            return Err(err(Code::PlanNeedsFiles, &[("engine", json!("local"))]));
        };
        let file_name = match choice.launch_target(&req.repo) {
            Some((file, _)) => file.to_string(),
            None => choice.file.clone(),
        };
        if explicit_file.is_some() || explicit_id.is_some() {
            req.file = Some(file_name.clone());
        }
        let (r3, p3) = (root.clone(), choice.path.clone());
        let sha = tokio::task::spawn_blocking(move || super::instance_adopt::digest_for_path(&r3, &p3))
            .await
            .ok()
            .flatten();
        // Keep the exact resolved library row id and the actual engine-paired shard paths/digests
        // in the approval record, so Start/pre-stop can refuse any post-plan substitution (including
        // a changed canonical copy beside the selected renamed first shard).
        local_selected_id = choice.launch_target(&req.repo).map(|(_, id)| id).or_else(|| explicit_id.clone());
        if let Some(id) = local_selected_id.clone() {
            let (r4, repo4, rev4, p4) = (root.clone(), req.repo.clone(), choice.revision.clone(), choice.path.clone());
            local_resolved_shards = tokio::task::spawn_blocking(move || resolved_shard_rows(&r4, &repo4, &rev4, &p4))
                .await
                .ok()
                .flatten();
            let _ = id;
        }
        let size = std::fs::metadata(&choice.path).map(|m| m.len()).unwrap_or(0);
        let quant = if file_name == card_first {
            card["files"][0]["quant"].as_str().unwrap_or("").to_string()
        } else {
            plinth_runtime::library::guess_quant(&file_name, &[choice.path.clone()]).unwrap_or_default()
        };
        (card["name"].as_str().unwrap_or("").to_string(), quant, vec![(file_name, size, sha)], card["verdict"].clone(), "imported".to_string(), card, None)
    } else {
        // The plan preview is made from the quick read (the CLI's `--quick`): the file list, sizes and
        // LFS hashes come from the repository listing either way, so the plan is exact where it matters
        // and is not held up by full header reads of every shard (issue #76). A pinned selection keeps
        // the full read, whose requested variant is judged exactly.
        let explicit_source = req.source.as_deref().and_then(RepoSource::parse);
        let (rep, _) = if let Some(pin) = &req.smart_source_commit {
            if !plinth_hub::probe::is_commit(pin) || req.revision.is_some() || explicit_source == Some(RepoSource::ModelScope) {
                return Err(err(Code::PlanNoComplete, &[]));
            }
            let result = hubmap::probe_cached_source(app, &req.repo, pin, Some(RepoSource::HuggingFace)).await?;
            if result.0.revision != *pin || result.0.source != RepoSource::HuggingFace {
                return Err(err(Code::PlanNoComplete, &[]));
            }
            result
        } else if req.revision.is_some() {
            hubmap::probe_cached_source(app, &req.repo, req.revision.as_deref().unwrap_or("main"), explicit_source).await?
        } else {
            hubmap::probe_quick_source(app, &req.repo, "main", explicit_source).await?
        };
        let requested_revision = req.revision.is_some();
        // A ModelScope report names the commit it listed; pinning to it is what keeps the plan and
        // the download on the same revision even if the branch moves meanwhile.
        if rep.source == RepoSource::ModelScope && req.revision.is_none() {
            req.revision = Some(rep.revision.clone());
        }
        let mut source_info = plan_sources(app, &rep, explicit_source, address_named || requested_revision).await;
        if let Some(pin) = &req.smart_source_commit {
            source_info.automatic_commit = Some(pin.clone());
        }
        let network = app.settings();
        if network.smart_source && network.source_order.kinds().len() == 2 &&
            (source_info.automatic_commit.is_none() || network.hf_token.is_some() || network.modelscope_token.is_some()) {
            source_info.locked = true;
        }
        let card = hubmap::card_from_probe(app, &root, &rep, &super::hw::hub_hardware(&hw), &facts)?;
        let file = req.file.as_deref().filter(|f| !f.is_empty()).unwrap_or_else(|| card["files"][card["recommended"].as_u64().unwrap_or(0) as usize]["name"].as_str().unwrap_or(""));
        if let Some(id) = native_hub::engine(file) {
            check_pack_engine(&req, id, file)?;
            let candidate = rep.native_packs.iter().find(|p| p.file.path == file).ok_or_else(|| err(Code::FileNotFound, &[("file", json!(file))]))?;
            let pack = native_hub::candidate(&rep, &candidate.file).map_err(|c| errors::coded_string(&c))?;
            native_hub::support(app, &root, &facts, file, id).map_err(|c| errors::coded_string(&c))?;
            return plan_native_hub(app, &root, &hw, &facts, &rep, file, pack, selected_build).await;
        }
        // Preserve the ordinary library key for automatic HF selections. Pin the
        // network reads separately so a moving branch cannot change a shard mid-run.
        let pinned = req.revision.is_some();
        let (v, revision) = if rep.source == RepoSource::ModelScope {
            if plinth_hub::probe::is_commit(&rep.revision) {
                gguf_selection(&rep, file, true)?
            } else {
                // A ModelScope deployment that named no commit (an old base): the files are still
                // identified by their published SHA-256, and the revision is the one that was listed.
                let v = pick_variant(&rep.variants, file, rep.recommended_variant.as_deref()).ok_or_else(|| err(Code::PlanNoComplete, &[]))?;
                (v, rep.revision.clone())
            }
        } else {
            gguf_selection(&rep, file, pinned)?
        };
        let verdict = card["files"].as_array().and_then(|a| a.iter().find(|f| f["variant_id"] == v.id.as_str())).map(|f| f["verdict"].clone()).unwrap_or(Value::Null);
        let files = v.files.iter().map(|f| (f.path.clone(), f.size, f.sha256.clone())).collect::<Vec<_>>();
        // Keep local reuse for ordinary selections. A pinned download uses the content store instead.
        // An explicit library row is an exact choice: it must never be replaced by a matching import.
        let imported = if pinned || req.smart_source_commit.is_some() || exact_row { None } else {
            let (root, files) = (root.clone(), files.clone());
            tokio::task::spawn_blocking(move || super::library::matching_import(&root, &files)).await.map_err(|e| e.to_string())?
        };
        if let Some(local) = imported {
            let mut j = Box::pin(plan_inner(app, h, PlanReq { repo: local.clone(), file: None, engine: req.engine.clone(), library_root: req.library_root.clone(), revision: None, smart_source_commit: None, source: None, library_id: None, download_projector: false }, selected_build)).await?;
            j["preferred_local"] = json!(local);
            j["hub_repo"] = json!(req.repo);
            return Ok(j);
        }
        if pinned {
            req.revision = Some(revision.clone());
            req.file = Some(v.files[0].path.clone());
        }
        (card["name"].as_str().unwrap_or("").to_string(), v.quant.clone().unwrap_or_else(|| v.id.clone()), files, verdict, revision, card, Some(source_info))
    };
    // A vision model's projector, when this repository ships one and the chosen files do not already carry
    // it, joins the plan's downloads (issue #73): the prepare page offers the fetch, and accepting goes
    // through the existing download path like every other file of the plan.
    let files = with_projector_file(files, &card);
    if verdict["level"] == "unsupported" {
        return Err(err(Code::PlanUnsupported, &[]));
    }
    // An instance may be adopted only for the exact live library row file of the selected model:
    // its id (repository, revision folder and file name with its extension), size and basename
    // must agree. Unpinned Hub selections not in the library, other revisions, other repositories
    // and other formats are never adopted.
    {
        let first_file = files.first().map(|f| f.0.clone()).unwrap_or_default();
        let sel_rev = if req.repo.starts_with("local/") { None } else { Some(revision.as_str()) };
        if let Some(sel) = super::instance_adopt::resolve_selection_row_with_id(&root, &req.repo, sel_rev, &first_file, req.library_id.as_deref()) {
            let selected_size = if req.repo.starts_with("local/") {
                // A local split row is identified by its total shard bytes, like its saved record.
                Some(super::instance_adopt::row_total_bytes(&sel).unwrap_or(sel.size_bytes))
            } else if files.len() == 1 {
                files.first().map(|f| f.1)
            } else {
                Some(files.iter().map(|f| f.1).sum())
            };
            // Content identity of the selected bytes, when known: a Hub listing's SHA-256 or the
            // resolved local file's digest. A record whose hash disagrees falls through to the
            // ordinary plan rather than launching another file or an older content-store blob.
            let selected_sha = if files.len() == 1 { files.first().and_then(|f| f.2.clone()) } else { None };
            let adopted = if req.repo.starts_with("local/") {
                super::instance_adopt::find_for_row(&root, &sel.library_id, selected_size, selected_sha.as_deref())
            } else {
                // A Hub listing's size/digest must also match the live local row before adoption:
                // otherwise the plan would select a record that its own start recheck rejects.
                adopt_live_hub_match(&root, &sel, selected_size, selected_sha.as_deref()).await
            };
            if let Some(adopted) = adopted {
                // Explicit engine and build choices win, and an engine without an instance launch
                // path falls through to the ordinary direct plan instead of adopting a dead end.
                if adoption_allowed_for_plan(&root, &adopted, req.engine.as_deref(), selected_build) {
                    // Bind the adoption approval to every live shard of the selected row. An
                    // incomplete split (for example a missing PLE-last part the Strata explicit
                    // table can pair, #356) is not adopted: it falls through to the ordinary plan
                    // which applies the engine's own explicit-PLE rules.
                    if let Some(shards) = snapshot_adopt_shards(&root, &sel).await {
                        return Ok(plan_adopt(app, &req, &root, &card, &files, name.clone(), quant.clone(), &adopted, &sel, selected_size, selected_sha.as_deref(), &shards));
                    }
                }
            }
        }
    }
    // The engine: the one asked for, else the card's recommended default ([`plinth_engines::recommend`]: the card class and the
    // model family decide, and llama.cpp is the last entry). A choice already made for this model is passed in by the screen and
    // wins here.
    let asked = req.engine.as_deref().filter(|e| !e.is_empty()).map(str::to_string);
    let engine = asked.or_else(|| {
        if req.revision.is_some() { None } else { card["engine_default"].as_str().map(str::to_string) }
    }).unwrap_or_else(|| "llama_cpp".to_string());
    if let Some(id) = qeng::engine_id(&engine).filter(|i| qeng::Q4.contains(i)) {
        let mut pj = plan_q4_with_build(app, h, &req, id, &hw, &root, name, quant, verdict, selected_build).await?;
        // the same order the card and the Studio list, so the engine choice shows why it is first and which one is the fallback
        pj["engine_order"] = card["engine_order"].clone();
        pj["engine_default"] = card["engine_default"].clone();
        return Ok(pj);
    }
    let bi = {
        let (a, r, f) = (app.clone(), root.clone(), facts.clone());
        tokio::task::spawn_blocking(move || engine::build_info(&a, &r, &f)).await.map_err(|e| e.to_string())?
    };
    let engine_dl = if bi.installed || bi.found_existing.is_some() { 0 } else { bi.size_mb.saturating_mul(1_000_000) };
    let space = space::plan(&root, &req.repo, &revision, &files, None, engine_dl);
    let (dl_bytes, reuse_bytes) = (space.fetch, space.reuse);
    let mut downloads = vec![];
    for ((path, size, _), reuse) in files.iter().zip(&space.hits) {
        let origin = source_info.as_ref().and_then(|s| s.origins.get(path));
        let fallback = origin.and_then(|o| o.fallbacks.first()).map(|f| json!({
            "from": f.from.as_str(), "to": f.to.as_str(), "reason": f.reason
        }));
        downloads.push(json!({
            "name": path, "size_gb": gb(*size), "reuse": reuse,
            "source": origin.map(|o| o.source.as_str()).unwrap_or(RepoSource::HuggingFace.as_str()),
            "source_endpoint": origin.map(|o| o.endpoint.clone()).unwrap_or_default(),
            "identity": origin.map(|o| o.identity.as_str()).unwrap_or(RepoSource::HuggingFace.as_str()),
            "fallback": fallback,
        }));
    }
    let free = space.volumes[0].free;
    let mut problems: Vec<_> = space.problem().into_iter().collect();
    let big = Big { download_bytes: dl_bytes.saturating_add(engine_dl), write_bytes: 0, target: root.clone(), ledger_root: root.clone(), free_bytes: free };
    if let Some(r) = big.refused() {
        problems.push(r);
    }
    let problems: Vec<Value> = problems.iter().map(|c| c.to_json()).collect();
    let id = app.next_id("plan");
    let first = files.first().map(|f| f.0.clone()).unwrap_or_default();
    let mut pj = json!({
        "id": id, "repo": req.repo, "name": name, "file": first, "quant": quant, "engine": "llama_cpp", "engine_name": "llama.cpp",
        "revision": req.revision,
        // The sources this download will try, in order (issue #80) — the prepare page shows the first
        // one as the current source and offers copy-links for the chosen source.
        "source_order": source_fields(app, false)["source_order"].clone(),
        "source_plan": source_fields(app, false)["source_plan"].clone(),
        // The identity authority of this plan and, per file, the registry that will supply it. A
        // fallback is never silent: `source_notes` groups the reasons and `downloads[i].fallback`
        // names the file's own.
        "source_authority": source_info.as_ref().map(|s| s.authority.as_str()).unwrap_or("huggingface"),
        "source_authority_endpoint": source_info.as_ref().map(|s| s.endpoint.clone()).unwrap_or_default(),
        "source_explicit": source_info.as_ref().map(|s| s.explicit).unwrap_or(false),
        // An explicit address is honoured exactly: the download may not wander to the other
        // registry, whichever one the person named.
        "source_locked": source_info.as_ref().is_some_and(|s| s.locked),
        "smart_source_commit": source_info.as_ref().and_then(|s| s.automatic_commit.as_deref()),
        "source_notes": source_info.as_ref().map(|s| s.notes.clone()).unwrap_or_default(),
        "library_root": root.to_string_lossy(), "downloads": downloads, "download_gb": gb(dl_bytes), "reuse_gb": gb(reuse_bytes),
        // #268's per-volume space block, and #289's null: `free_gb` is null when the folder cannot be read,
        // the UI says "unknown", not zero.
        "space": space, "disk_needed_gb": gb(space.volumes[0].peak), "free_gb": free.map(gb), "ok": problems.is_empty(), "problems": problems,
        "needs_convert": false, "verdict": verdict, "confirm": big.json(),
        // The multimodal state (issue #73): whether the model understands images and whether its local files
        // hold the projector. A projector this repository ships but the plan does not reuse becomes a fetch
        // offer on the prepare page; a native pack never warns about one.
        "multimodal": multimodal_state_for_plan(&card, &downloads),
        // What the engine of this run says it can read (issue #282). A plan describes a start that has not happened
        // yet, so there is no run to ask: the answer is unknown, and unknown is never shown as "on" or as "text only".
        "run_vision": plan_run_vision(&multimodal_state_for_plan(&card, &downloads)),
        "engine_install": { "needed": !bi.installed, "label": bi.label, "size_mb": bi.size_mb },
        "engine_order": card["engine_order"].clone(), "engine_default": card["engine_default"].clone(),
        "steps": [
            { "key": "check", "label_key": "prepare.step.check", "detail": m(Code::PlanStepCheck) },
            { "key": "download", "label_key": "prepare.step.download", "detail": if dl_bytes == 0 { m(Code::PlanStepDlReuse) } else { mp(Code::PlanStepDownload, &[("size", json!(dl_bytes))]) } },
            { "key": "convert", "label_key": "prepare.step.convert", "detail": m(Code::PlanStepNoConvert) },
            { "key": "launch", "label_key": "prepare.step.launch", "detail": m(Code::PlanStepLaunch) },
        ],
    });
    if let Some(id) = &local_selected_id {
        pj["source_exact_row"] = json!(true);
        pj["library_id"] = json!(id);
    }
    if let Some(shards) = &local_resolved_shards {
        if let Some(first_shard) = shards.first() {
            pj["resolved_path"] = first_shard["path"].clone();
            pj["resolved_sha256"] = first_shard["sha256"].clone();
        }
        pj["resolved_shards"] = json!(shards);
    }
    app.plans.lock().unwrap().insert(id.clone(), PlanRec { id, repo: req.repo, revision, file_label: first, engine: "llama_cpp".into(), library_root: root, files, json: pj.clone() });
    Ok(pj)
}

/// The multimodal state an engine plan shows for the model this PC already holds (issue #282): what the model's own
/// files say — a native pack from its own section table or picture companion, never from its extension — and what a
/// launch would pair for GGUF weights.
fn plan_multimodal(root: &Path, repo: &str, file: &str) -> Value {
    match find_model_path(root, repo, file) {
        Some(path) => serde_json::to_value(plinth_engines::vision::multimodal_state(&path, None)).unwrap_or(Value::Null),
        None => Value::Null,
    }
}

/// The two facts a plan keeps apart (issue #282): what the launch would ask the engine for, and what the engine of
/// this run says it can read. A plan is made before any run exists, so the second answer is unknown — never "on",
/// and never "text only".
fn plan_run_vision(state: &Value) -> Value {
    let requested = serde_json::from_value::<plinth_engines::vision::MultimodalState>(state.clone())
        .ok()
        .is_some_and(|s| plinth_engines::attachments::accepts_images(&s));
    serde_json::to_value(plinth_engines::modality::RunVision { requested, engine: plinth_engines::modality::InputModalities::Unknown }).unwrap_or(Value::Null)
}

/// The download sources this plan will be fetched from (issue #80): the settings' source order and
/// plan, read once at plan time so the prepare page names the source the download will actually try
/// first — including ModelScope when the person chose it. A native pack plan never goes through
/// ModelScope (native packs remain Hugging Face downloads), so it carries an empty plan and the page
/// offers no ModelScope links for it.
fn source_fields(app: &Arc<App>, native: bool) -> Value {
    let s = app.settings();
    if native {
        return json!({ "source_order": "huggingface_only", "source_plan": [] });
    }
    json!({
        "source_order": s.source_order.as_str(),
        "source_plan": s.source_plan().iter().map(|e| json!({ "kind": e.kind.as_str(), "endpoint": e.endpoint })).collect::<Vec<_>>(),
    })
}

/// The multimodal state a prepare plan shows (issue #73), refined from the card with what the plan itself
/// found on disk: a projector the repository ships that the plan would download (not reuse) is fetchable
/// and not present yet; one already reused is present. A native pack's state comes from its card and never
/// warns. The fetch itself goes through the existing download path (the plan's `downloads` list).
fn multimodal_state_for_plan(card: &Value, downloads: &[Value]) -> Value {    let mut state = card["multimodal"].clone();
    if state.is_null() {
        return state;
    }
    let shipped = downloads.iter().any(|d| plinth_engines::vision::is_mmproj_file(d["name"].as_str().unwrap_or("")));
    if shipped {
        let reused = downloads.iter().any(|d| plinth_engines::vision::is_mmproj_file(d["name"].as_str().unwrap_or("")) && d["reuse"] == json!(true));
        state["understands_images"] = json!(true);
        state["projector_fetchable"] = json!(true);
        state["projector_present"] = json!(reused);
    }
    state
}

/// The projector file a vision model's plan should carry beside its weights (issue #73): the one the
/// repository ships (the card's `projector_file`, from the probe's `mmproj` groups), when the chosen files
/// do not already include a projector and the model understands images. `None` for a text model, for a
/// native pack (its engine supplies vision), and for a repository that ships no projector.
fn projector_for_plan(card: &Value, files: &[(String, u64, Option<String>)]) -> Option<(String, u64, Option<String>)> {
    let state = &card["multimodal"];
    if state["kind"] == json!("native_pack") || state["understands_images"] != json!(true) {
        return None;
    }
    if files.iter().any(|(p, _, _)| plinth_engines::vision::is_mmproj_file(p)) {
        return None;
    }
    let name = card["projector_file"].as_str().filter(|s| !s.is_empty())?;
    let size = card["projector_bytes"].as_u64().unwrap_or(0);
    let sha = card["projector_sha256"].as_str().map(str::to_string);
    Some((name.to_string(), size, sha))
}

/// `files` plus the plan's projector file, when there is one ([`projector_for_plan`]).
fn with_projector_file(mut files: Vec<(String, u64, Option<String>)>, card: &Value) -> Vec<(String, u64, Option<String>)> {
    if let Some(p) = projector_for_plan(card, &files) {
        files.push(p);
    }
    files
}

fn check_pack_engine(req: &PlanReq, id: plinth_engines::EngineId, file: &str) -> Result<(), String> {
    if req.engine.as_deref().is_some_and(|e| !e.is_empty() && e != id.as_str()) {
        return Err(native_hub::wrong_engine(file, id).plain());
    }
    Ok(())
}

fn parse_plan_build(id: plinth_engines::EngineId, text: Option<&str>) -> Result<Option<plinth_engines::BuildRef>, String> {
    match text.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(value) => plinth_engines::engine_build::parse_build_ref(id, value)
            .map(Some)
            .ok_or_else(|| err(Code::NoBuild, &[("engine", json!(qeng::label(id)))])),
    }
}

/// The installed build a saved definition would actually use now. A pinned definition is
/// resolved only when its exact build is installed; a follow-active definition uses the
/// active build (or the first installed build when there is no active pointer).
fn adopted_definition_build(root: &Path, adopted: &super::instance_adopt::AdoptMatch) -> Option<plinth_engines::BuildRef> {
    let engine_ref: plinth_engines::instances::EngineRef = serde_json::from_value(adopted.config.get("engine")?.clone()).ok()?;
    let lib = plinth_engines::Library::new(root);
    let installed = plinth_engines::engine_build::installed_builds(&lib, engine_ref.id);
    if engine_ref.follow_active {
        installed.into_iter().next().map(|b| b.build)
    } else {
        let configured = engine_ref.configured_build()?;
        installed.into_iter().find(|b| b.build == configured).map(|b| b.build)
    }
}

/// Whether this Prepare selection may adopt `adopted`: explicit engine/build choices win and an
/// engine with no saved-instance launch path keeps the ordinary direct plan.
fn adoption_allowed_for_plan(root: &Path, adopted: &super::instance_adopt::AdoptMatch, asked_engine: Option<&str>, selected_build: Option<&str>) -> bool {
    super::instance_adopt::engine_choice_allows(asked_engine, &adopted.engine)
        && super::instance_adopt::engine_can_start_instance(&adopted.engine)
        && adoption_allows_selected_build(root, adopted, selected_build)
}

/// An explicit Prepare build choice wins over instance adoption: a saved instance pinned to
/// build A must not be adopted when build B of the same engine was selected. A follow-active
/// instance is never adopted under an explicit choice either: its launch re-resolves
/// `active.json`, so an update or rollback before startup could override the selected build.
/// Falling through to the ordinary plan lets the selected build be honored (or its
/// missing-build refusal be shown) without changing the saved instance.
fn adoption_allows_selected_build(root: &Path, adopted: &super::instance_adopt::AdoptMatch, selected_build: Option<&str>) -> bool {
    let Some(text) = selected_build.map(str::trim).filter(|s| !s.is_empty()) else { return true; };
    let Some(engine) = qeng::engine_id(&adopted.engine) else { return false; };
    let Some(wanted) = plinth_engines::engine_build::parse_build_ref(engine, text) else { return false; };
    let Some(engine_ref) = serde_json::from_value::<plinth_engines::instances::EngineRef>(adopted.config.get("engine").cloned().unwrap_or(Value::Null)).ok() else {
        return false;
    };
    if engine_ref.follow_active {
        return false;
    }
    adopted_definition_build(root, adopted).as_ref() == Some(&wanted)
}

async fn plan_native_hub(app: &Arc<App>, root: &Path, hw: &plinth_runtime::HardwareProfile, facts: &plinth_engines::HardwareFacts, rep: &plinth_hub::ProbeReport, file: &str, pack: native_hub::Pack<'_>, selected_build: Option<&str>) -> Result<Value, String> {
    let id = pack.engine;
    let _ = parse_plan_build(id, selected_build)?;
    // Native packs and engine builds stay Hugging Face/GitHub downloads: ModelScope is a model-file
    // source only. Refusing here beats downloading a pack whose companion set is not on ModelScope.
    if rep.source == RepoSource::ModelScope {
        return Err(errors::coded_string(&Coded::new(Code::HubInput).with(
            "detail",
            "native packs (.strata/.basalt/.ninfer) are downloaded from Hugging Face only; choose the same model on Hugging Face for its pack",
        )));
    }
    if id == plinth_engines::EngineId::Strata {
        native_hub::inspect_strata(app, &rep.repo, &rep.revision, file).await?;
    } else if id == plinth_engines::EngineId::Ninfer {
        // Inspection returns the full file set declared by the pack directory, including
        // continuations whose names do not follow the optional `.part-NNNN` convention.
        let selected = native_hub::inspect_ninfer(app, &rep.repo, &rep.revision, file, &rep.repo_files).await?;
        return finish_native_plan(app, root, hw, facts, rep, file, id, selected, selected_build).await;
    }
    let selected: Vec<plinth_hub::repo::RepoFile> = pack.files.iter().map(|f| (*f).clone()).collect();
    finish_native_plan(app, root, hw, facts, rep, file, id, selected, selected_build).await
}

fn native_missing_engine_problems(id: plinth_engines::EngineId, install: &Value) -> Vec<Value> {
    // An unresolved explicit build or active pointer is a start-only refusal: Download Only
    // remains available, and Prepare+Start reports the original build refusal before downloading.
    if let Some(problem) = install.get("selection_problem").filter(|v| !v.is_null()) {
        return vec![problem.clone()];
    }
    // A discoverable build is preparable: qeng::run imports it after the pack download. Only
    // refuse when neither an installed nor a discoverable build can launch the pack.
    if id == plinth_engines::EngineId::Ninfer
        && install["launch_ready"].as_bool() != Some(true)
        && install["preparable"].as_bool() != Some(true)
    {
        vec![Coded::new(Code::QengNinferMissing).with("engine", json!(id.label())).to_json()]
    } else {
        Vec::new()
    }
}

async fn finish_native_plan(
    app: &Arc<App>, root: &Path, hw: &plinth_runtime::HardwareProfile, facts: &plinth_engines::HardwareFacts,
    rep: &plinth_hub::ProbeReport, file: &str, id: plinth_engines::EngineId, selected: Vec<plinth_hub::repo::RepoFile>, selected_build: Option<&str>,
) -> Result<Value, String> {
    let free = free_bytes_for(hw, root);
    let chosen_build = parse_plan_build(id, selected_build)?;
    let (a, r, f) = (app.clone(), root.to_path_buf(), facts.clone());
    let install = tokio::task::spawn_blocking(move || qeng::native_install_estimate_blocking(&a, &r, id, &f, free, chosen_build.as_ref())).await.map_err(|e| e.to_string())?.map_err(|e| e.plain())?;
    let engine_bytes = install["download_bytes"].as_u64().unwrap_or(0);
    let files: Vec<_> = selected.iter().map(|f| (f.path.clone(), f.size, f.sha256.clone())).collect();
    let space = space::plan(root, &rep.repo, &rep.revision, &files, Some(file), 0);
    let (fetch, reuse, free) = (space.fetch, space.reuse, space.volumes[0].free);
    let downloads: Vec<Value> = files.iter().zip(&space.hits).map(|((name, size, _), hit)| {
        json!({ "name": name, "size_gb": gb(*size), "reuse": hit })
    }).collect();
    let write = if id == plinth_engines::EngineId::Strata {
        plinth_engines::write_estimate::native_tokenizer_upper_bound(selected.iter().skip(2).map(|f| f.size).fold(0, u64::saturating_add))
    } else { 0 };
    let big = Big { download_bytes: fetch, write_bytes: 0, target: root.to_path_buf(), ledger_root: root.to_path_buf(), free_bytes: free };
    let start_big = Big { download_bytes: fetch.saturating_add(engine_bytes), write_bytes: write, ..big.clone() };
    let problems = |b: &Big| b.refused().into_iter().chain(space.problem()).map(|c| c.to_json()).collect::<Vec<_>>();
    // NInfer has no installer route: without a usable build a launch cannot succeed, so refuse
    // Prepare+Start before any download. Download Only remains valid and keeps its own problems.
    let missing_engine = native_missing_engine_problems(id, &install);
    let start_problems: Vec<Value> = missing_engine.into_iter().chain(problems(&start_big)).collect();
    let problems: Vec<Value> = problems(&big);
    let key = app.next_id("plan");
    let pj = json!({
        "id": key, "repo": rep.repo, "file": file, "quant": id.label(), "engine": id.as_str(), "engine_name": id.label(),
        "revision": rep.revision, "name": rep.repo.rsplit('/').next().unwrap_or(&rep.repo),
        // Native packs stay Hugging Face downloads (issue #80): no ModelScope source is offered.
        "source_order": "huggingface_only", "source_plan": [],
        "source_authority": "huggingface", "source_authority_endpoint": rep.endpoint.clone(), "source_explicit": false, "source_locked": false, "source_notes": [],
        "library_root": root.to_string_lossy(), "downloads": downloads, "download_gb": gb(fetch), "reuse_gb": gb(reuse),
        "space": space, "disk_needed_gb": gb(space.volumes[0].peak), "free_gb": free.map(gb),
        "native_download": { "engine_bytes": engine_bytes, "start_confirm": start_big.json(), "start_problems": start_problems },
        "selected_build": install["selected_build"],
        "ok": problems.is_empty(), "problems": problems, "confirm": big.json(), "engine_install": {
            "needed": install["installed"] == false, "label": id.label(), "size_mb": engine_bytes / 1_000_000,
            "engine_missing": install["engine_missing"], "download_available": install["download_available"],
            "launch_ready": install["launch_ready"], "preparable": install["preparable"],
            "note": install["note"], "link_existing": install["link_existing"], "selected_build": install["selected_build"],
        },
        "steps": [
            { "key": "check", "label_key": "prepare.step.check", "detail": m(Code::PlanStepCheck) },
            { "key": "download", "label_key": "prepare.step.download", "detail": mp(Code::PlanStepDownload, &[("size", json!(fetch))]) },
            { "key": "convert", "label_key": "prepare.step.convert", "detail": if write == 0 { m(Code::PlanStepNoConvert) } else { mp(Code::PlanStepConvertWrite, &[("approx", json!(true)), ("size", json!(write)), ("path", json!(root.display().to_string()))]) } },
            { "key": "launch", "label_key": "prepare.step.launch", "detail": m(Code::PlanStepLaunch) },
        ]
    });
    app.plans.lock().unwrap().insert(key.clone(), PlanRec { id: key, repo: rep.repo.clone(), revision: rep.revision.clone(), file_label: file.into(), engine: id.as_str().into(), library_root: root.to_path_buf(), files, json: pj.clone() });
    Ok(pj)
}

/// The one question a start asks about the plan's folder: is it still a folder? A plan keeps the folder it was made for,
/// and between the plan and the start a disk can be unplugged or the folder removed; a run into it would fail halfway. Free
/// space is not asked here: an unknown figure was let through at the plan (`Space::problem` refuses only a figure it
/// measured), and the run's own check re-reads what it can. The answer is the start's refusal, `plan_root_gone`, naming the
/// folder. `spawn_run` calls this before registering a task, so a refused plan never leaves a busy task behind.
fn check_plan_root(root: &Path) -> Result<(), String> {
    if root.is_dir() {
        return Ok(());
    }
    Err(err(Code::PlanRootGone, &[("path", json!(root.display().to_string()))]))
}

pub fn spawn_run(app: &Arc<App>, handle: AppHandle, plan_id: &str, mode: &str, confirmed: bool) -> Result<String, String> {
    let mut plan = app.plans.lock().unwrap().get(plan_id).cloned().ok_or_else(|| err(Code::PlanExpired, &[]))?;
    let native_download = !plan.json["native_download"].is_null();
    let adopt = plan.json["adopt_instance"].as_bool() == Some(true);
    if native_download && mode == "prepare_and_start" {
        plan.json["confirm"] = plan.json["native_download"]["start_confirm"].clone();
        plan.json["problems"] = plan.json["native_download"]["start_problems"].clone();
        plan.json["ok"] = json!(plan.json["problems"].as_array().is_some_and(Vec::is_empty));
    }
    if native_download || !plan.json["space"].is_null() {
        if let Some(problem) = plan.json["problems"].as_array().and_then(|p| p.first()).and_then(|p| serde_json::from_value::<Coded>(p.clone()).ok()) {
            return Err(errors::coded_string(&problem));
        }
    }
    // Big actions need the user's yes, with the exact size shown; a refused plan never starts.
    guard::check_run(&plan.json, confirmed).map_err(|u| u.plain())?;
    if confirmed && plan.json["confirm"]["required"] == json!(true) {
        let c = &plan.json["confirm"];
        app.log(&handle, "info", "prepare", format!("Big action confirmed: download {} bytes, write {} bytes, location {} ({} bytes free)", c["download_bytes"], c["write_bytes"], c["target_path"].as_str().unwrap_or(""), c["free_bytes"]));
    }
    // Validate everything that can refuse BEFORE a task entry exists: a refused plan must never leave a busy task behind.
    if qeng::is_q4(&plan.engine) && qeng::engine_id(&plan.engine).is_none() {
        return Err(err(Code::PlanEngineChanged, &[("engine", json!(plan.engine))]));
    }
    // A plan is approved by the identity of its model files, by content: a plan without one is not approved, whatever it shows.
    if !adopt && qeng::is_q4(&plan.engine) && !native_download {
        let stem = std::path::Path::new(&plan.file_label).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        qeng::check_approvable(&plan.json, &stem).map_err(|u| u.plain())?;
    }
    check_plan_root(&plan.library_root)?;
    // Registered through the move gate: a library move that is running refuses this task instead of writing into the
    // folder whose files are moving (issue #125).
    let (task, ctl) = app.register_task("task")?;
    // The run the page can find again after a reload (issue #130): the plan it started from, the files it downloads and
    // the latest progress of each step. Nothing about how the run works changes here.
    if !plan.files.is_empty() && !plan.repo.starts_with("local/") {
        plan.json["manifest"] = json!(super::download_history::manifest(&plan));
        if plan.json["download_id"].is_null() {
            plan.json["download_id"] = json!(format!("{}-{task}", now_ms()));
        }
    }
    match app.track_run(super::state::RunRec {
        task_id: task.clone(),
        mode: mode.to_string(),
        plan: plan.json.clone(),
        repo: plan.repo.clone(),
        revision: plan.revision.clone(),
        engine: plan.engine.clone(),
        library_root: plan.library_root.clone(),
        files: plan.files.iter().map(|f| f.0.clone()).collect(),
        started_ms: now_ms(),
        steps: Mutex::new(HashMap::new()),
        ctl: ctl.clone(),
    }) {
        Ok(None) => {}
        Ok(Some(existing)) => {
            ctl.done.store(true, Ordering::SeqCst);
            return Ok(existing);
        }
        Err(error) => {
            ctl.done.store(true, Ordering::SeqCst);
            return Err(error);
        }
    }
    let (app2, t, mode) = (app.clone(), task.clone(), mode.to_string());
    tauri::async_runtime::spawn(async move {
        // `done` is set however the future ends (return, early error, panic), so the task never stays "busy".
        let _done = DoneOnDrop(ctl.clone());
        if !adopt && qeng::is_q4(&plan.engine) && !native_download {
            qeng::run(app2, handle, t, plan, mode, ctl).await
        } else {
            run(app2, handle, t, plan, mode, ctl).await
        }
    });
    Ok(task)
}

/// Marks a task finished when its future ends, whichever way it ends.
struct DoneOnDrop(Arc<TaskCtl>);
impl Drop for DoneOnDrop {
    fn drop(&mut self) {
        self.0.done.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Only the server-side plan and this download's immutable settings snapshot may authorize a race.
fn model_download_config(
    settings: &plinth_runtime::Settings, plan: &Value, files: &[(String, u64, Option<String>)], native: bool,
) -> DownloaderConfig {
    let mut cfg = DownloaderConfig::from_settings(settings);
    let Some(pin) = plan["smart_source_commit"].as_str().filter(|s| plinth_hub::probe::is_commit(s)) else { return cfg };
    let endpoints = cfg.source_plan();
    let snapshot = endpoints.iter().map(|ep| json!({"kind": ep.kind.as_str(), "endpoint": ep.endpoint})).collect::<Vec<_>>();
    if native || !settings.smart_source || settings.hf_token.is_some() || settings.modelscope_token.is_some()
        || plan["source_locked"] != false || plan["source_explicit"] != false || plan["source_plan"] != json!(snapshot) {
        return cfg;
    }
    let Some(authority) = endpoints.into_iter().find(|ep| plan["source_authority"] == ep.kind.as_str()
        && plan["source_authority_endpoint"] == ep.endpoint) else { return cfg };
    cfg.smart_authority = Some((authority, pin.to_owned()));
    cfg.smart_source_files = files.iter().filter(|(path, size, sha)| {
        path.to_ascii_lowercase().ends_with(".gguf") && *size >= DownloaderConfig::SMART_SOURCE_MIN_BYTES
            && sha.is_some() && plan["downloads"].as_array().is_some_and(|rows| {
                rows.iter().find(|row| row["name"] == path.as_str()).is_some_and(|row| row["reuse"] == false)
            })
    }).map(|(path, _, _)| path.clone()).collect();
    cfg
}

#[derive(Default)]
struct FileRoute {
    first: Option<String>,
    latest: Option<String>,
}

impl FileRoute {
    fn observe(&mut self, ep: Option<&str>) -> (Option<String>, bool) {
        if let Some(ep) = ep {
            self.first.get_or_insert_with(|| ep.to_owned());
            self.latest = Some(ep.to_owned());
        }
        (self.latest.clone(), self.first != self.latest)
    }
}

struct Agg {
    routes: HashMap<String, FileRoute>,
    per: HashMap<String, TaskProgress>,
}

/// The phase of one downloader event, as the page words it (issue #228), and the retry note of an event that says an
/// endpoint failed and which one is being tried next. Only the states the runtime really reports are named: queued,
/// starting (= connecting to the source), downloading, verifying, importing, paused. A switching note turns the next
/// `download` event into `retrying` until bytes flow again (the runtime clears its note on the first written chunk).
/// States that end a task (Done, Skipped, Failed, Cancelled) are reported by the step's own `state` instead.
fn download_phase(p: &TaskProgress) -> (&'static str, Option<Value>) {
    let retry = p.message.as_ref().filter(|m| m.code == Code::ProgressSwitching).map(|m| {
        json!({
            "from": m.params.get("from").cloned().unwrap_or(Value::Null),
            "to": m.params.get("to").cloned().unwrap_or(Value::Null),
            "reason": m.params.get("reason").cloned().unwrap_or(Value::Null),
        })
    });
    let phase = match p.state {
        TaskState::Queued => "queued",
        TaskState::Starting => "connecting",
        TaskState::Paused => "paused",
        TaskState::Verifying => "verifying",
        TaskState::Importing => "importing",
        TaskState::Downloading if retry.is_some() => "retrying",
        _ => "downloading",
    };
    (phase, retry)
}

/// Snapshot every shard of the selected live row by exact path, size and content digest: this
/// is the whole-file identity the adopt plan is approved for and rechecked against before start.
async fn snapshot_adopt_shards(root: &Path, sel: &super::instance_adopt::RowSelection) -> Option<Vec<Value>> {
    let paths = super::instance_adopt::row_shard_paths(sel)?;
    let mut out = Vec::with_capacity(paths.len());
    for (file, path) in paths {
        let size = std::fs::metadata(&path).ok()?.len();
        let (r2, p2) = (root.to_path_buf(), path);
        let sha = tokio::task::spawn_blocking(move || super::instance_adopt::digest_for_path(&r2, &p2))
            .await
            .ok()
            .flatten()?;
        out.push(json!({ "file": file, "size": size, "sha256": sha }));
    }
    Some(out)
}

async fn run(app: Arc<App>, h: AppHandle, task: String, mut plan: PlanRec, mode: String, ctl: Arc<TaskCtl>) {
    // An adopt plan starts the recorded instance verbatim: no download, no conversion, no re-planning.
    // The plan carries the exact row id it was made for and is re-checked here before any start.
    if plan.json["adopt_instance"].as_bool() == Some(true) {
        let alias = plan.json["adopt_alias"].as_str().unwrap_or_default().to_string();
        ev(&h, &task, "check", "done", json!({ "message": m(Code::PrepCheckDone) }));
        ev(&h, &task, "download", "done", json!({ "pct": 1.0, "message": m(Code::PrepAllReused) }));
        ev(&h, &task, "convert", "skipped", json!({ "message": m(Code::PrepNoConvert) }));
        if mode == "prepare_and_start" {
            ev(&h, &task, "launch", "running", json!({ "message": mp(Code::PrepStarting, &[("name", json!(alias))]) }));
            match verify_adopt_plan(&app, &plan).await {
                Ok((matched, shards)) => match start_adopted_inner(&app, Some(&h), &matched, Some(&shards)).await {
                    Ok(()) => ev(&h, &task, "launch", "done", json!({ "message": m(Code::PrepReady), "finished": true })),
                    Err(u) => ev_err(&h, &task, "launch", &u),
                },
                Err(u) => ev_err(&h, &task, "launch", &u),
            }
        } else {
            ev(&h, &task, "launch", "ready", json!({ "message": m(Code::PrepReadyAnytime), "finished": true }));
        }
        return;
    }
    let name = plan.repo.rsplit('/').next().unwrap_or(&plan.repo).to_string();
    app.log(&h, "info", "prepare", format!("Preparing {} · {} · task {task}", plan.repo, plan.engine));
    let local = plan.repo.starts_with("local/");
    let native_download = !plan.json["native_download"].is_null();
    let exact_library_id = plan.json["library_id"].as_str().map(str::trim).filter(|id| !id.is_empty()).map(str::to_owned);
    let exact_row_plan = !plinth_hub::probe::is_commit(&plan.revision)
        && plan.json["source_exact_row"].as_bool() == Some(true)
        && exact_library_id.is_some();
    let _watch = qeng::spawn_watchdog(plan.library_root.clone(), ctl.clone()).await;

    // 1. check: space again (it changes), and remember the library choice.
    ev(&h, &task, "check", "running", json!({ "message": m(Code::PrepChecking) }));
    let hw = app.refresh_hardware().await;
    // Refresh the download plan after confirmation. Whole-file estimates
    // would refuse already allocated parts and fully cached downloads.
    let space = if exact_row_plan {
        // Exact-row weights are already local, but an explicitly requested missing projector is fetched:
        // keep the per-file reuse flags the plan approved so space and progress account for it.
        let reuse: Vec<bool> = plan.files.iter().enumerate().map(|(i, _)| {
            plan.json["downloads"].as_array().and_then(|a| a.get(i)).and_then(|d| d["reuse"].as_bool()).unwrap_or(true)
        }).collect();
        space::plan_with_reuse(&plan.library_root, &plan.repo, &plan.revision, &plan.files, native_download.then_some(plan.file_label.as_str()), 0, Some(&reuse))
    } else {
        space::plan(&plan.library_root, &plan.repo, &plan.revision, &plan.files, native_download.then_some(plan.file_label.as_str()), 0)
    };
    if let Some(problem) = space.problem() {
        let u = UiErr::of(problem);
        app.log(&h, "error", "prepare", format!("The check failed: {}", u.english()));
        ev_err(&h, &task, "check", &u);
        return;
    }
    if let Err(error) = remember_plan_library(&app, &plan.library_root).await {
        ev_err(&h, &task, "check", &error);
        return;
    }
    let lib = match Library::open(&plan.library_root) {
        Ok(l) => l,
        Err(e) => {
            ev_err(&h, &task, "check", &errors::from_runtime(&e));
            return;
        }
    };
    ev(&h, &task, "check", "done", json!({ "message": m(Code::PrepCheckDone) }));

    // 2a. the engine build comes first (it is small and decides whether the rest can run).
    if !native_download {
        ev(&h, &task, "download", "running", json!({ "message": m(Code::PrepCheckingEngine), "pct": 0.0 }));
        let (h2, t2) = (h.clone(), task.clone());
        let r = engine::ensure_build(&app, &h, &plan.library_root, move |p| {
            let pct = p.total_bytes.filter(|t| *t > 0).map(|t| p.done_bytes as f64 / t as f64).unwrap_or(0.0);
            ev(&h2, &t2, "download", "running", json!({ "phase": "engine", "message": mp(Code::PrepInstallingEngine, &[("detail", json!(p.message.clone().unwrap_or_else(|| p.task.clone())))]), "file": p.task, "pct": pct * 0.05 }));
        })
        .await;
        if let Err(u) = r {
            ev_err(&h, &task, "download", &u);
            return;
        }
    }
    if ctl.cancelled.load(Ordering::SeqCst) {
        ev(&h, &task, "download", "cancelled", json!({ "message": m(Code::PrepCancelled) }));
        return;
    }

    // 2b. files
    let reuse_plan = local || exact_row_plan;
    let to_fetch: Vec<(usize, &(String, u64, Option<String>))> = plan
        .files
        .iter()
        .enumerate()
        .filter(|(i, _)| plan.json["downloads"][*i]["reuse"] != json!(true) || !reuse_plan)
        .collect();
    let total: u64 = plan.files.iter().enumerate().filter(|(i, _)| !space.hits[*i]).map(|(_, f)| f.1).fold(0, u64::saturating_add);
    let counted: std::collections::HashSet<String> = plan.files.iter().enumerate().filter(|(i, _)| !space.hits[*i]).map(|(_, f)| format!("download:{}", key_of(&plan, &f.0))).collect();
    let mut model_path: Option<PathBuf> = None;
    let stage = if native_download {
        match lib.download_stage() {
            Ok(dir) => Some(dir),
            Err(e) => {
                ev_err(&h, &task, "download", &errors::from_runtime(&e));
                return;
            }
        }
    } else { None };
    let mut outcomes = Vec::new();
    if !local && !to_fetch.is_empty() {
        let mut settings = app.settings();
        // A plan made from an explicit ModelScope address must never fall back to a Hugging Face
        // repository of the same name, even when the settings' ordinary order starts there.
        if plan.json["source_locked"] == json!(true) {
            if plan.json["source_authority"].as_str() == Some("modelscope") {
                settings.source_order = plinth_runtime::download::SourceOrder::ModelScopeOnly;
                if let Some(ep) = plan.json["source_authority_endpoint"].as_str().filter(|e| !e.is_empty()) {
                    settings.modelscope_endpoints = vec![ep.to_string()];
                }
            } else {
                settings.source_order = plinth_runtime::download::SourceOrder::HuggingFaceOnly;
                if let Some(ep) = plan.json["source_authority_endpoint"].as_str().filter(|e| !e.is_empty()) {
                    if !settings.endpoints.iter().any(|e| e == ep) {
                        settings.endpoints.insert(0, ep.to_string());
                    }
                }
            }
        }
        let agg = Arc::new(Mutex::new(Agg { per: HashMap::new(), routes: HashMap::new() }));

        let sink = {
            // Cloned for the sink: it names the source behind each endpoint (issue #80) while the
            // downloader below is built from the same settings.
            let (agg, h2, t2, counted, src_settings) = (agg.clone(), h.clone(), task.clone(), counted.clone(), settings.clone());
            FnSink(move |p: &TaskProgress| {
                if !counted.contains(&p.task_id) && !matches!(p.state, TaskState::Failed) {
                    return;
                }
                let mut g = agg.lock().unwrap();
                g.per.insert(p.task_id.clone(), p.clone());
                let (done, rate): (u64, u64) = g.per.values().fold((0, 0), |a, x| (a.0 + x.bytes_done.min(x.bytes_total.max(x.bytes_done)), a.1 + x.rate_bps));
                // Later phases may omit the endpoint. Never borrow another shard's route.
                let (cur_ep, switched) = g.routes.entry(p.task_id.clone()).or_default().observe(p.endpoint.as_deref());
                let pct = if total > 0 { (done as f64 / total as f64).min(1.0) } else { 1.0 };
                let state = match p.state {
                    TaskState::Paused => "paused",
                    TaskState::Failed | TaskState::Cancelled => return, // reported once, after the files finish
                    _ => "running",
                };
                // The phase the page words (issue #228), from the downloader's own state; the retry note names the endpoint
                // that failed, the reason and where the bytes resume from — all of it the runtime's words, not a guess here.
                let (phase, retry) = download_phase(p);
                let smart_source = p.message.as_ref().filter(|m| matches!(m.code,
                    Code::SmartSourceFaster | Code::SmartSourceOrder | Code::SmartSourceFallback |
                    Code::SmartSourceCached | Code::SmartSourceSlow));
                let eta = if rate > 0 { total.saturating_sub(done) as f64 / rate as f64 } else { 0.0 };
                let msg = match p.state {
                    TaskState::Verifying => mp(Code::PrepVerifyingFile, &[("file", json!(p.label))]),
                    TaskState::Importing => mp(Code::PrepImporting, &[("file", json!(p.label))]),
                    TaskState::Paused => m(Code::PrepPaused),
                    TaskState::Queued => mp(Code::PrepQueued, &[("file", json!(p.label))]),
                    _ => mp(Code::PrepDownloading, &[("file", json!(p.label))]),
                };
                // The registry behind the endpoint doing the downloading (issue #80): matched against
                // the settings' source plan, so the prepare page can name ModelScope when ModelScope
                // served the bytes. `None` (an asset URL, a bare mirror) reads as Hugging Face.
                let cur_source = cur_ep.as_deref().and_then(|ep| src_settings.source_plan().iter().find(|s| s.endpoint == ep).map(|s| s.kind.as_str().to_string()));
                ev(&h2, &t2, "download", state, json!({ "phase": phase, "retry": retry, "smart_source": smart_source, "smart_cross": smart_source.is_some() && src_settings.source_order.kinds().len() == 2, "bytes_done": done, "bytes_total": total, "pct": pct, "rate_bps": rate, "eta_s": eta, "endpoint": cur_ep, "source": cur_source, "switched": switched, "file": p.label, "message": msg }));
            })
        };
        let mut cfg = model_download_config(&settings, &plan.json, &plan.files, native_download);
        // Losing permission to compare sources must never lose the network pin.
        if cfg.smart_authority.is_none() && plan.json["source_authority"] == "huggingface" {
            if let Some(pin) = plan.json["smart_source_commit"].as_str() {
                let Some(hf) = cfg.source_plan().into_iter().find(|s| s.kind.as_str() == "huggingface") else {
                    ev_err(&h, &task, "download", &errors::ui(Code::PlanNoComplete, &[], &[]));
                    return;
                };
                cfg.smart_authority = Some((hf, pin.to_owned()));
            }
        }
        let automatic = cfg.smart_authority.is_some();
        let dl = match Downloader::new(lib.clone(), cfg, Arc::new(sink)) {
            Ok(d) => d,
            Err(e) => {
                ev_err(&h, &task, "download", &errors::from_runtime(&e));
                return;
            }
        };
        let mut handles: Vec<(String, DownloadHandle)> = vec![];
        for (idx, (path, size, sha)) in &to_fetch {
            let preferred = match plan.json["downloads"][*idx]["source"].as_str() {
                _ if automatic => None,
                Some("modelscope") => Some(plinth_runtime::download::DownloadSourceKind::ModelScope),
                Some("huggingface") => Some(plinth_runtime::download::DownloadSourceKind::HuggingFace),
                _ => None,
            };
            let req = download_request(&plan.repo, &plan.revision, path, *size, sha.clone(), preferred);
            let started = match &stage { Some(dir) => dl.start_staged(req, dir), None => dl.start(req) };
            match started {
                Ok(hd) => handles.push((path.clone(), hd)),
                Err(e) => {
                    for (_, hd) in &handles {
                        hd.cancel_keep_partial();
                    }
                    for (_, hd) in handles { let _ = hd.wait().await; }
                    ev_err(&h, &task, "download", &errors::from_runtime(&e));
                    return;
                }
            }
        }
        // Pause, resume and cancel from the UI are applied here; the downloader does the rest.
        let mut was_paused = false;
        let mut cancelled = false;
        loop {
            if handles.iter().all(|(_, hd)| hd.is_finished()) {
                break;
            }
            let (p, c) = (ctl.paused.load(Ordering::SeqCst), ctl.cancelled.load(Ordering::SeqCst));
            if c && !cancelled {
                cancelled = true;
                handles.iter().for_each(|(_, hd)| hd.cancel_keep_partial());
            } else if p != was_paused && !c {
                was_paused = p;
                handles.iter().for_each(|(_, hd)| if p { hd.pause() } else { hd.resume() });
                if !p {
                    ev(&h, &task, "download", "running", json!({ "message": m(Code::PrepResuming) }));
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let mut first_err: Option<plinth_runtime::Error> = None;
        let mut saved = 0u64;
        for (path, hd) in handles {
            match hd.wait().await {
                Ok(o) => {
                    if o.placement == DownloadPlacement::AlreadyInStore {
                        saved += o.size;
                        app.log(&h, "info", "prepare", format!("Reusing existing content {path} ({:.2} GB, same fingerprint, not downloaded again)", gb(o.size)));
                    } else {
                        app.log(&h, "info", "prepare", format!("Downloaded {path} · {:.2} GB · source {} · resumed {:.2} GB · {:.1} s{}", gb(o.size), o.endpoint.clone().unwrap_or_default(), gb(o.resumed_bytes), o.elapsed_ms as f64 / 1000.0, if o.failed_endpoints.is_empty() { String::new() } else { format!(" · failed sources: {}", o.failed_endpoints.join("; ")) }));
                    }
                    if model_path.is_none() {
                        model_path = Some(o.materialized.clone());
                    }
                    if native_download { outcomes.push(o); }
                }
                Err(plinth_runtime::Error::Cancelled) => {}
                Err(e) => {
                    app.log(&h, "error", "prepare", format!("Download failed {path}: {e}"));
                    first_err.get_or_insert(e);
                }
            }
        }
        if ctl.guard_hit.load(Ordering::SeqCst) {
            let msg = Coded::new(Code::GuardStopped).with("written", ctl.written.load(Ordering::SeqCst)).with("ledger", guard::ledger_label(&plan.library_root));
            app.log(&h, "warn", "prepare", msg.english());
            ev_err(&h, &task, "download", &UiErr::new(msg, &[OPEN_LOGS]));
            return;
        }
        if cancelled || ctl.cancelled.load(Ordering::SeqCst) {
            app.log(&h, "warn", "prepare", "The download was cancelled");
            ev(&h, &task, "download", "cancelled", json!({ "message": m(Code::PrepCancelled) }));
            return;
        }
        if let Some(e) = first_err {
            ev_err(&h, &task, "download", &errors::from_runtime(&e));
            return;
        }
        let _ = saved;
    }
    if let Some(stage) = stage {
        let (a, r, rev, f, facts, c) = (app.clone(), plan.repo.clone(), plan.revision.clone(), plan.file_label.clone(), engine_facts(&hw), ctl.clone());
        let start = mode == "prepare_and_start";
        let prepared = tokio::task::spawn_blocking(move || {
            let path = native_hub::publish(&a, &lib, stage.path(), &r, &rev, &f, outcomes, &facts, &c)?;
            Ok::<_, UiErr>(if start {
                let model = qeng::model_files(&path)?;
                let engines = plinth_engines::Library::new(lib.root());
                Some(plinth_engines::qwen4::identity_now(&engines, &model).map_err(|e| errors::from_engines(&e))?)
            } else { None })
        }).await;
        let identity = match prepared {
            Ok(Ok(identity)) => identity,
            Ok(Err(u)) if u.coded.code == Code::DownloadCancelled => { ev(&h, &task, "download", "cancelled", json!({ "message": m(Code::PrepCancelled) })); return; }
            Ok(Err(u)) => { ev_err(&h, &task, "download", &u); return; }
            Err(e) => { ev_err(&h, &task, "download", &UiErr::of(Coded::new(Code::InternalError).with("detail", e.to_string()))); return; }
        };
        ev(&h, &task, "download", "done", json!({ "pct": 1.0, "message": m(Code::PrepFilesReady) }));
        if let Some(identity) = identity {
            plan.json["q4"] = json!({ "inputs": identity });
            plan.json["confirm"]["download_bytes"] = plan.json["native_download"]["engine_bytes"].clone();
            // Keep this watcher until the engine's own watcher has taken over (`qeng::run` starts one on the same control):
            // dropping it first would leave a window where neither watches the library, and engine install bytes written
            // in that window would never be charged against the budget.
            let result = qeng::run(app, h, task, plan, mode, ctl).await;
            drop(_watch);
            return result;
        }
        ev(&h, &task, "convert", "skipped", json!({ "message": m(Code::PrepNoConvert) }));
        ev(&h, &task, "launch", "ready", json!({ "message": m(Code::PrepReadyAnytime), "finished": true }));
        return;
    }
    if plan.revision == "main" && !exact_row_plan {
        super::hfupd::remember(&app, &plan.repo, &plan.files);
    }
    let reused: f64 = plan.json["reuse_gb"].as_f64().unwrap_or(0.0);
    ev(&h, &task, "download", "done", json!({ "pct": 1.0, "message": if total > 0 { m(Code::PrepDone) } else if reused > 0.0 { m(Code::PrepAllReused) } else { m(Code::PrepFilesReady) } }));
    ev(&h, &task, "convert", "skipped", json!({ "message": m(Code::PrepNoConvert) }));

    // 4. launch
    if mode == "prepare_and_start" {
        ev(&h, &task, "launch", "running", json!({ "message": mp(Code::PrepStarting, &[("name", json!(name))]) }));
        let revision = plinth_hub::probe::is_commit(&plan.revision).then_some(plan.revision.as_str());
        let (file, library_id) = if exact_row_plan {
            let Some(id) = exact_library_id.clone() else {
                ev_err(&h, &task, "launch", &UiErr::new(Coded::new(Code::PlanNeedsFiles).with("engine", json!("llama.cpp")), &[errors::GO_MODELS]));
                return;
            };
            let (r2, repo2, file2, id2) = (plan.library_root.clone(), plan.repo.clone(), plan.file_label.clone(), id);
            let resolved = tokio::task::spawn_blocking(move || resolve_exact_plan_row(&r2, &repo2, &file2, &id2))
                .await
                .ok()
                .flatten();
            match resolved {
                Some((file, id)) => (file, Some(id)),
                None => {
                    ev_err(&h, &task, "launch", &UiErr::new(Coded::new(Code::PlanNeedsFiles).with("engine", json!("llama.cpp")), &[errors::GO_MODELS]));
                    return;
                }
            }
        } else {
            let file = match revision {
                Some(_) => plan.file_label.clone(),
                None => model_path.as_deref().and_then(|p| path_rel(&lib, p, &plan)).unwrap_or_else(|| plan.file_label.clone()),
            };
            // The row this run just wrote, when the plan's revision is not a commit: a branch or a ModelScope folder is not
            // a remote revision, and the old unpinned lookup would answer `main` (or whichever folder happens to be first)
            // instead of the folder this plan downloaded. The listing's own file id is the local identity the start takes.
            let library_id = revision.is_none().then(|| model_path.as_deref().and_then(|p| row_id_of(&lib, p))).flatten();
            (file, library_id)
        };
        // Hold the start (and any healthy current backend) to the plan's recorded row id and
        // actual shard paths/digests. A plan made before the files changed needs re-confirmation;
        // this runs before start_instance_approved so nothing is stopped on refusal.
        if let Err(u) = verify_resolved_plan_shards(&plan.library_root, &plan.repo, &plan).await {
            ev_err(&h, &task, "launch", &u);
            return;
        }
        let approved_shards = plan.json.get("resolved_shards").and_then(Value::as_array).filter(|a| !a.is_empty()).cloned();
        if let Some(shards) = &approved_shards {
            let loads = shards.iter().filter_map(|s| {
                Some(format!("{} sha256={}", s["path"].as_str()?, s["sha256"].as_str()?))
            }).collect::<Vec<_>>().join("; ");
            app.log(&h, "info", "prepare", format!("Approved {} shards for {}: {loads}", shards.len(), plan.repo));
        }
        let preset = super::settings::saved_preset(&app, &plan.repo, &file);
        match engine::start_instance_approved_checked(&app, &h, &plan.repo, &file, "llama_cpp", preset, None, None, revision, library_id.as_deref(), approved_shards.as_deref()).await {
            Ok(()) => ev(&h, &task, "launch", "done", json!({ "message": m(Code::PrepReady), "finished": true })),
            Err(u) => ev_err(&h, &task, "launch", &u),
        }
    } else {
        ev(&h, &task, "launch", "ready", json!({ "message": m(Code::PrepReadyAnytime), "finished": true }));
    }
}

pub(super) fn download_request(
    repo: &str,
    revision: &str,
    file: &str,
    size: u64,
    sha256: Option<String>,
    preferred_source: Option<plinth_runtime::download::DownloadSourceKind>,
) -> DownloadRequest {
    DownloadRequest { repo: repo.into(), revision: revision.into(), file: file.into(), expected_sha256: sha256, expected_size: Some(size), preferred_source }
}

fn key_of(plan: &PlanRec, file: &str) -> String {
    plinth_runtime::download::state::key(&plan.repo, &plan.revision, file)
}

/// The library file id of a file a prepare run wrote (`owner/repo/<folder>/<file>`), from its real path: the listing's
/// own id when the bytes are in the library, or the id an import sidecar names. `None` when this file is not one the
/// listing names; the caller then keeps the old revision/file lookup, never another file picked by this helper.
fn row_id_of(lib: &Library, path: &Path) -> Option<String> {
    super::hub::split_model_path(lib.root(), path).map(|(_, _, id)| id)
        .or_else(|| plinth_engines::manage::model_id_of_file(&plinth_engines::Library::new(lib.root()), path))
}

fn path_rel(_lib: &Library, p: &Path, plan: &PlanRec) -> Option<String> {
    let base = plan.library_root.join("models");
    let rel = p.strip_prefix(base).ok()?;
    // models/<owner>/<repo>/<revision>/<file...>
    let parts: Vec<String> = rel.components().skip(3).map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    if parts.is_empty() { None } else { Some(parts.join("/")) }
}

/// The read that makes a plan approvable, shown on the prepare screen: the same `task://progress` channel as a run, under
/// `kind: "plan"`, carrying the file, its part of the set, and the bytes read of it. The plan is not approved before this read has
/// named the files by their content; the screen only shows that it is going on.
pub struct PlanRead {
    h: AppHandle,
    shards: Vec<PathBuf>,
    ple: Option<PathBuf>,
}

impl PlanRead {
    /// The read is over (however it ended): the screen stops showing it.
    fn finish(&self) {
        let _ = self.h.emit("task://progress", json!({ "task_id": "plan", "kind": "plan", "step": "check", "state": "done", "ts_ms": now_ms() }));
    }
}

impl plinth_engines::adapter::Progress for PlanRead {
    fn event(&self, e: plinth_engines::adapter::ProgressEvent) {
        if let Some(p) = plan_read_event(&e, &self.shards)
            .or_else(|| plan_ple_read_event(&e, self.ple.as_deref()))
            .or_else(|| plan_base_event(&e))
        {
            let _ = self.h.emit("task://progress", p);
        }
    }
}

/// The plan read of the chosen PLE table outside the model's shards (task `hash ple`), shown as its own file line while the
/// large file is read once, with the same progress fields as a model part.
pub fn plan_ple_read_event(e: &plinth_engines::adapter::ProgressEvent, ple: Option<&Path>) -> Option<Value> {
    if e.task != "hash ple" {
        return None;
    }
    let file = ple?.file_name().map(|f| f.to_string_lossy().into_owned())?;
    let pct = e.total_bytes.filter(|t| *t > 0).map(|t| (e.done_bytes as f64 / t as f64).clamp(0.0, 1.0)).unwrap_or(0.0);
    Some(json!({
        "task_id": "plan", "kind": "plan", "step": "check", "state": "running",
        "file": file, "part": 1, "parts": 1,
        "bytes_done": e.done_bytes, "bytes_total": e.total_bytes,
        "pct": pct, "message": e.message, "ts_ms": now_ms(),
    }))
}

/// The event that shows the read of the official base pack a Basalt patch would apply to: one file, so part 1 of 1.
pub fn plan_base_event(e: &plinth_engines::adapter::ProgressEvent) -> Option<Value> {
    if e.task != "hash basalt-base" {
        return None;
    }
    let pct = e.total_bytes.filter(|t| *t > 0).map(|t| (e.done_bytes as f64 / t as f64).clamp(0.0, 1.0)).unwrap_or(0.0);
    Some(json!({
        "task_id": "plan", "kind": "plan", "step": "check", "state": "running",
        "file": plinth_engines::basalt::native_pack::BASE_FILE, "part": 1, "parts": 1,
        "bytes_done": e.done_bytes, "bytes_total": e.total_bytes, "pct": pct, "message": e.message, "ts_ms": now_ms(),
    }))
}

/// The event that shows one part of a plan's read: `None` for an event that is not about a part of this model set (`task` is
/// `hash weights:shard-N`, see [`plinth_engines::model_digest`]). `shards` names each part, so the screen shows the file, its
/// part and how many parts the set has, next to the bytes read.
pub fn plan_read_event(e: &plinth_engines::adapter::ProgressEvent, shards: &[PathBuf]) -> Option<Value> {
    let n = e.task.rsplit_once("shard-").and_then(|(_, s)| s.parse::<usize>().ok()).filter(|n| *n > 0)?;
    let file = shards.get(n - 1)?.file_name().map(|f| f.to_string_lossy().into_owned())?;
    let pct = e.total_bytes.filter(|t| *t > 0).map(|t| (e.done_bytes as f64 / t as f64).clamp(0.0, 1.0)).unwrap_or(0.0);
    Some(json!({
        "task_id": "plan", "kind": "plan", "step": "check", "state": "running",
        "file": file, "part": n, "parts": shards.len(), "bytes_done": e.done_bytes, "bytes_total": e.total_bytes,
        "pct": pct, "message": e.message, "ts_ms": now_ms(),
    }))
}

/// The plan for Strata, PolyStrata or Basalt. The model files must already be in the library (imported or downloaded):
/// the conversion reads them in place and writes only into `derived/` of the library.
///
/// A model that has a recorded instance at its exact live library row starts that instance instead
/// of re-planning: nothing is downloaded or converted. The plan carries the exact row id and alias;
/// the run re-checks both before starting. The instance's own strict model identity is still enforced
/// by the registry (`instances::model::resolve`).
#[allow(clippy::too_many_arguments)]
fn plan_adopt(
    app: &Arc<App>,
    req: &PlanReq,
    root: &Path,
    card: &Value,
    files: &[(String, u64, Option<String>)],
    name: String,
    quant: String,
    adopted: &super::instance_adopt::AdoptMatch,
    sel: &super::instance_adopt::RowSelection,
    selected_size: Option<u64>,
    selected_sha256: Option<&str>,
    approved_shards: &[Value],
) -> Value {
    let id = app.next_id("plan");
    let engine = adopted.engine.clone();
    let label = engine.parse::<plinth_engines::EngineId>().map(|i| i.label().to_string()).unwrap_or_else(|_| engine.clone());
    let total: u64 = files.iter().map(|f| f.1).sum();
    let downloads: Vec<Value> = files.iter().map(|(p, s, _)| json!({ "name": p, "size_gb": gb(*s), "reuse": true })).collect();
    let pj = json!({
        "id": id, "repo": req.repo, "name": name, "file": sel.file, "quant": quant,
        "engine": engine, "engine_name": label.clone(),
        "engine_install": { "needed": false, "label": label, "size_mb": 0 },
        "adopt_instance": true, "adopt_alias": adopted.alias, "adopt_library_id": sel.library_id,
        "adopt_folder": sel.folder, "adopt_revision": sel.revision,
        "adopt_size_bytes": selected_size.unwrap_or(sel.size_bytes), "adopt_row_bytes": sel.size_bytes,
        "adopt_sha256": selected_sha256, "adopt_shards": approved_shards,
        "adopt_config": adopted.config,
        "ok": true, "library_root": root.to_string_lossy(), "downloads": downloads,
        "download_gb": 0.0, "reuse_gb": gb(total), "disk_needed_gb": 0.0, "free_gb": 0.0, "problems": [],
        "engine_order": json!([{ "engine": engine, "name": label, "tier": "native", "fallback": false,
            "reason": { "code": "engine_choice_instance", "params": { "alias": adopted.alias } } }]),
        "engine_default": engine,
        "confirm": { "download_bytes": 0, "write_bytes": 0, "target": root.to_string_lossy(), "ledger_root": root.to_string_lossy(), "free_bytes": 0 },
        "steps": [], "warnings": [], "notices": [], "derived": Value::Null, "verdict": card["verdict"].clone(),
    });
    app.plans.lock().unwrap().insert(id.clone(), PlanRec { id: id.clone(), repo: req.repo.clone(), revision: sel.folder.clone(), file_label: sel.file.clone(), engine: engine.clone(), library_root: root.to_path_buf(), files: files.to_vec(), json: pj.clone() });
    pj
}

fn same_library_root(a: &Path, b: &Path) -> bool {
    a == b || plinth_runtime::library::resolved_display(a) == plinth_runtime::library::resolved_display(b)
}

/// Re-check an adopt plan against the active library and its approved definition/row/shards before
/// any layer or process is touched. The plan is bound to `plan.library_root`: if the active library
/// differs (explicitly, or because the library was switched after approval) it is refused with no
/// start side effects and the active library is left unchanged. A changed launch/engine/model
/// configuration, row content, or shard set is refused the same way.
async fn verify_adopt_plan(app: &Arc<App>, plan: &PlanRec) -> Result<(super::instance_adopt::AdoptMatch, Vec<Value>), UiErr> {
    let alias = plan.json["adopt_alias"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| errors::ui(Code::InstanceInvalid, &[("detail", json!("the adopt plan has no approved instance alias"))], &[]))?;
    let expected_id = plan.json["adopt_library_id"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| errors::ui(Code::InstanceInvalid, &[("detail", json!("the adopt plan has no approved library row"))], &[]))?;
    let expected_size = plan.json["adopt_size_bytes"].as_u64();
    let expected_row_size = plan.json["adopt_row_bytes"].as_u64().or(expected_size);
    let expected_sha = plan.json["adopt_sha256"].as_str();
    let expected_config = plan.json.get("adopt_config").filter(|v| !v.is_null()).cloned().ok_or_else(|| errors::ui(Code::InstanceInvalid, &[("detail", json!(format!("the adopt plan for {alias:?} has no approved definition configuration")))], &[]))?;
    let active = app.library_root().await;
    if !same_library_root(&active, &plan.library_root) {
        return Err(errors::ui(Code::InstanceInvalid, &[("detail", json!(format!("the approved plan belongs to library {} but the active library is {}; nothing was started and the active library was not changed", plan.library_root.display(), active.display())))], &[]));
    }
    let matched = super::instance_adopt::verify_alias_checked(
        &plan.library_root,
        alias,
        expected_id,
        expected_size,
        expected_sha,
    )
    .filter(|m| m.engine == plan.engine && m.config == expected_config);
    let Some(matched) = matched else {
        return Err(errors::ui(Code::InstanceInvalid, &[("detail", json!(format!("instance {alias:?} no longer names the approved row {expected_id:?}, its content, engine or configuration")))], &[]));
    };
    if !verify_plan_row(&plan.library_root, expected_id, expected_row_size, expected_sha).await {
        return Err(errors::ui(Code::InstanceInvalid, &[("detail", json!(format!("instance {alias:?} no longer matches the approved row {expected_id:?} and its content")))], &[]));
    }
    let Some(shards) = plan.json.get("adopt_shards").and_then(Value::as_array).filter(|a| !a.is_empty()).cloned() else {
        return Err(errors::ui(Code::InstanceInvalid, &[("detail", json!(format!("the adopt plan for {alias:?} has no approved shard set")))], &[]));
    };
    if !verify_plan_shards(&plan.library_root, expected_id, &shards).await {
        return Err(errors::ui(Code::InstanceInvalid, &[("detail", json!(format!("instance {alias:?} no longer matches the approved shards of {expected_id:?}")))], &[]));
    }
    Ok((matched, shards))
}

/// Start a recorded instance and publish it as the desktop's single `/v1` backend, keeping the
/// record's exact library identity in the app state. Shared by Studio `instance_start` and the
/// Prepare adopt plan; both verify the library/config/row while holding the one switch gate.
pub(crate) async fn start_adopted(app: &Arc<App>, h: &AppHandle, matched: &super::instance_adopt::AdoptMatch) -> Result<(), UiErr> {
    start_adopted_inner(app, Some(h), matched, None).await
}

/// The shared direct adopted start. It is the only path that starts/publishes a saved instance
/// from Studio or Prepare: under `switch_gate` it re-verifies the active library and approved
/// definition/row/shards, binds acquisition and launch to the approved library/definition snapshot,
/// stops the host's current adopted publication by its exact runner identity (a failure keeps
/// ownership/route/locks and returns before any successor starts), then starts and publishes the
/// instance while holding the host operation lock so a gateway switch cannot interleave.
pub(super) async fn start_adopted_inner(
    app: &Arc<App>,
    h: Option<&AppHandle>,
    matched: &super::instance_adopt::AdoptMatch,
    approved_shards: Option<&[Value]>,
) -> Result<(), UiErr> {
    start_adopted_inner_with_follow_active(app, h, matched, approved_shards, false).await
}

/// An update restart follows the active build only when the update really switched builds;
/// otherwise the exact original pin is kept. The approved definition itself is never rewritten.
pub(super) async fn start_adopted_inner_with_follow_active(
    app: &Arc<App>,
    h: Option<&AppHandle>,
    matched: &super::instance_adopt::AdoptMatch,
    approved_shards: Option<&[Value]>,
    follow_active: bool,
) -> Result<(), UiErr> {
    start_adopted_inner_for_update(app, h, matched, approved_shards, follow_active, false, None).await
}

/// Restart an adopted definition after an update. `previous_build` is the build that was
/// actually running before this update, which can differ from the saved pin after an earlier
/// successful update. It affects only this launch; the persisted definition is never rewritten.
pub(super) async fn start_adopted_inner_for_update(
    app: &Arc<App>,
    h: Option<&AppHandle>,
    matched: &super::instance_adopt::AdoptMatch,
    approved_shards: Option<&[Value]>,
    follow_active: bool,
    require_empty: bool,
    previous_build: Option<plinth_engines::BuildRef>,
) -> Result<(), UiErr> {
    let failed_token = app.instance.lock().unwrap().instance_id.clone();
    let result = start_adopted_inner_for_update_impl(app, h, matched, approved_shards, follow_active, require_empty, previous_build.clone()).await;
    if (follow_active || previous_build.is_some() || require_empty) && result.is_err() {
        // Preparation can fail before the ordinary start body marks the page `starting`. The
        // update has already stopped the old adopted publication, so its old PID/token must not
        // survive as a fictional running page. A real successor is never cleared here.
        let host = {
            let slot = app.slot.lock().await;
            match &*slot {
                crate::real::state::Slot::Host(host) if same_library_root(host.library.root(), &matched.library_root) => Some(host.clone()),
                _ => None,
            }
        };
        // Check again under the host operation and page locks. A successor that won during the
        // gap is preserved; after these locks are held, no later replacement can interleave.
        let preliminary_successor = host.as_ref().is_some_and(|host| host.running().is_some());
        #[cfg(test)]
        app.cross_test_gate("adopted.update_cleanup").await;
        #[cfg(test)]
        app.cross_test_gate("engupd.failed_cleanup.after_successor_check").await;
        let _operation = match &host {
            Some(host) => Some(host.operation().await),
            None => None,
        };
        let _page = app.page_publication.lock().unwrap_or_else(|p| p.into_inner());
        let successor = preliminary_successor || host.as_ref().is_some_and(|host| host.running().is_some());
        if !successor {
            let belongs_to_failed_restart = {
                let page = app.instance.lock().unwrap();
                page.instance_id == failed_token || (page.instance_id.is_empty() && page.state != "running")
            };
            if belongs_to_failed_restart {
                let coded = result.as_ref().err().map(|err| err.coded.clone());
                *app.run_dir.lock().unwrap() = None;
                *app.launch_spec.lock().unwrap() = None;
                super::engine::set_instance_opt(app, h, move |page| {
                    page.state = "error";
                    page.pid = 0;
                    page.port = 0;
                    page.started_ms = 0;
                    page.instance_id.clear();
                    page.message = coded.clone();
                    page.owner = super::state::Owner::Ui;
                });
            }
        }
    }
    result
}

async fn start_adopted_inner_for_update_impl(
    app: &Arc<App>,
    h: Option<&AppHandle>,
    matched: &super::instance_adopt::AdoptMatch,
    approved_shards: Option<&[Value]>,
    follow_active: bool,
    require_empty: bool,
    previous_build: Option<plinth_engines::BuildRef>,
) -> Result<(), UiErr> {
    let _gate = app.switch_gate.lock().await;
    let root = matched.library_root.clone();
    let active = app.library_root().await;
    if !same_library_root(&active, &root) {
        return Err(errors::ui(Code::InstanceInvalid, &[("detail", json!(format!("the approved instance belongs to library {} but the active library is {}; nothing was started and the active library was not changed", root.display(), active.display())))], &[]));
    }
    let current = super::instance_adopt::verify_alias_checked(&root, &matched.alias, &matched.library_id, Some(matched.size_bytes), matched.sha256.as_deref())
        .filter(|m| m.engine == matched.engine && m.config == matched.config);
    if current.is_none() {
        return Err(errors::ui(Code::InstanceInvalid, &[("detail", json!(format!("instance {:?} changed after approval; nothing was started", matched.alias)))], &[]));
    }
    if let Some(shards) = approved_shards {
        #[cfg(test)]
        app.cross_test_gate("adopted.shards").await;
        if shards.is_empty() || !verify_plan_shards(&root, &matched.library_id, shards).await {
            return Err(errors::ui(Code::InstanceInvalid, &[("detail", json!(format!("instance {:?} no longer matches its approved shards; nothing was started", matched.alias)))], &[]));
        }
    }
    // The async shard verification is a real await: settings can switch the active library A -> B
    // while it runs. Refuse such a change before acquiring any layer/host or stopping/starting
    // anything; never let the later lookup follow the new active library to B's same-named alias.
    let active_after_verify = app.library_root().await;
    if !same_library_root(&active_after_verify, &root) {
        return Err(errors::ui(Code::InstanceInvalid, &[("detail", json!(format!("the active library changed to {} while the approved instance for {} was being verified; nothing was started and the active library was not changed", active_after_verify.display(), root.display())))], &[]));
    }
    // Acquire the layer for the approved root explicitly, never by re-reading the active setting.
    let layer = super::instances::ensure_for_root(app, h, &root).await?;
    let definition = super::instances::definition_snapshot(&layer, &matched.alias)?;
    // Compare the raw persisted definition (the same normalized config snapshot the approval
    // bound) so older records with omitted optional fields normalize exactly as the approval did.
    let unchanged = super::instance_adopt::verify_alias_checked(&root, &matched.alias, &matched.library_id, Some(matched.size_bytes), matched.sha256.as_deref())
        .filter(|m| m.engine == matched.engine && m.config == matched.config);
    if unchanged.is_none() {
        return Err(errors::ui(Code::InstanceInvalid, &[("detail", json!(format!("instance {:?} changed after approval; nothing was started", matched.alias)))], &[]));
    }
    // Validate and prepare the successor before stopping the model that works now. A missing
    // model/build/config refusal leaves the current adopted/supervisor publication untouched.
    // Only this in-memory launch follows a successful update's new active build. The instance
    // definition and its original approval remain unchanged on disk and for all safety checks.
    let launch_definition = if follow_active {
        let mut d = definition.clone();
        d.engine.follow_active = true;
        d
    } else if let Some(build) = previous_build.as_ref() {
        let mut d = definition.clone();
        d.engine = plinth_engines::instances::EngineRef::new(build.engine, build.version.clone(), build.backend, None);
        d
    } else {
        definition.clone()
    };
    let mut launch = super::instances::prepare_definition_launch(&layer, &launch_definition).await?;
    #[cfg(test)]
    app.cross_test_gate("adopted.before.operation").await;
    let host = super::engine::host_for_root(app, &root).await?;
    let _op = host.operation().await;
    if require_empty && host.running().is_some() {
        return Err(UiErr::of(Coded::new(Code::SwitchBusy)));
    }
    let library_guard = app.library_switch.lock().await;
    let active_before_start = app.library_root().await;
    if !same_library_root(&active_before_start, &root) {
        return Err(errors::ui(Code::InstanceInvalid, &[("detail", json!(format!("the active library changed to {} while the approved instance for {} was being prepared; nothing was started", active_before_start.display(), root.display())))], &[]));
    }
    super::instances::verify_prepared_launch_before_stop(&layer, &definition, &launch).await?;
    // The approved shard set must still match the live row right before any healthy backend is
    // stopped: a later shard replaced/re-cased after preparation is refused here as well.
    if let Some(shards) = approved_shards {
        if shards.is_empty() || !verify_plan_shards(&root, &matched.library_id, shards).await {
            return Err(errors::ui(Code::InstanceInvalid, &[("detail", json!(format!("instance {:?} no longer matches its approved shards; nothing was stopped", matched.alias)))], &[]));
        }
    }
    let outcome = super::engine::stop_current_adopted_for_start(app, h, &matched.alias, false).await?;
    if outcome == super::engine::StartStopOutcome::KeptCurrent {
        return Ok(());
    }
    if outcome == super::engine::StartStopOutcome::Stopped {
        super::instances::refresh_launch_hardware(&host, &mut launch).await;
    }
    drop(library_guard);
    let identity = super::instance_adopt::identity_of_library_id(&matched.library_id);
    let repo = identity.as_ref().map(|i| i.repo.clone()).unwrap_or_default();
    let revision = identity.as_ref().and_then(|i| i.revision.clone());
    let file = identity.as_ref().map(|i| i.file.clone()).unwrap_or_else(|| matched.file.clone());
    let name = matched.alias.clone();
    let engine_id = matched.engine.clone();
    let library_id = matched.library_id.clone();
    super::engine::set_instance_opt(app, h, move |i| {
        *i = super::state::Instance {
            state: "starting",
            repo,
            revision,
            library_id: Some(library_id),
            name: name.clone(),
            file,
            engine: engine_id,
            message: Some(Coded::new(Code::InstPreparing)),
            ..super::state::Instance::stopped()
        };
    });
    let result: Result<(), UiErr> = async {
        let watch = super::instances::subscribe_adoption(&layer, &matched.alias).await;
        let effective_mmproj = Some(launch.prepared.options.mmproj.clone());
        let effective_build = if follow_active || previous_build.is_some() {
            let build = launch_definition.resolve_engine(&layer.library).map_err(|e| UiErr::of(e.coded()))?.build;
            // The prepared launch and the reconstructed host publication must describe the same
            // actual build; the saved pin remains only in `definition` on disk.
            launch.prepared.options.build = Some(build.clone());
            Some(build)
        } else {
            None
        };
        let prepared = super::instances::PreparedStart { definition, launch };
        let row = super::instances::start_prepared(&layer, prepared).await?;
        #[cfg(test)]
        app.cross_test_gate("adopted.after.start").await;
        // If the active library changed while the engine was starting, do not publish a run for
        // a library that is no longer active: stop the exact runner just started and refuse.
        let active_after_start = app.library_root().await;
        if !same_library_root(&active_after_start, &root) {
            // Do not publish an unapproved instance. Stop its exact runner generation and report
            // a failed cleanup (for example CleanupStuck) truthfully as stop_failed; ownership,
            // the queue wall and retryable control stay with that exact runner in the registry.
            if let Some(token) = super::instances::runner_token(&layer, &matched.alias).await {
                super::instances::stop_generation_reported(&layer, &matched.alias, token).await?;
            }
            return Err(errors::ui(Code::InstanceInvalid, &[("detail", json!(format!("the active library changed to {} while instance {:?} was starting; it was stopped and not published", active_after_start.display(), matched.alias)))], &[]));
        }
        super::cmds::publish_instance_inner(app, h, &layer, &matched.alias, row["port"].as_u64(), watch, effective_mmproj, effective_build).await?;
        Ok(())
    }
    .await;
    if let Err(u) = &result {
        let coded = u.coded.clone();
        super::engine::set_instance_opt(app, h, move |i| {
            if i.state == "starting" {
                i.state = "error";
                i.message = Some(coded.clone());
                i.owner = super::state::Owner::Ui;
            }
        });
    }
    result
}

/// Whether the live local row still matches the selection's expected total bytes and content
/// digest. Used before a Hub selection may reuse a saved instance, so the plan and the start's
/// own row recheck can never disagree about the bytes on disk.
async fn live_row_matches_selection(root: &Path, sel: &super::instance_adopt::RowSelection, expected_size: Option<u64>, expected_sha: Option<&str>) -> bool {
    let Some(live_size) = super::instance_adopt::row_total_bytes(sel) else { return false };
    if let Some(expected_size) = expected_size {
        if live_size != expected_size {
            return false;
        }
    }
    let Some(expected_sha) = expected_sha.map(str::trim).filter(|s| !s.is_empty()) else { return true };
    let (root2, path) = (root.to_path_buf(), sel.path.clone());
    let current = tokio::task::spawn_blocking(move || super::instance_adopt::digest_for_path(&root2, &path))
        .await
        .ok()
        .flatten();
    current.is_some_and(|sha| sha.eq_ignore_ascii_case(expected_sha))
}

/// A saved instance for a Hub selection, only when the live retained local row still has the
/// Hub selection's total size and digest and the recorded instance matches that same identity.
async fn adopt_live_hub_match(
    root: &Path,
    sel: &super::instance_adopt::RowSelection,
    selected_size: Option<u64>,
    selected_sha: Option<&str>,
) -> Option<super::instance_adopt::AdoptMatch> {
    if !live_row_matches_selection(root, sel, selected_size, selected_sha).await {
        return None;
    }
    super::instance_adopt::find_for_row(root, &sel.library_id, selected_size.or_else(|| super::instance_adopt::row_total_bytes(sel)), selected_sha)
}

/// The recorded instance whose model is exactly the selected live library row, when the workbench
/// starts a model. Matching is by the exact row id (repository, revision folder, file with its
/// extension) and basename, never by a stripped stem or a repository prefix.
pub(crate) async fn match_instance_for(
    root: &Path,
    repo: &str,
    file: &str,
    revision: Option<&str>,
    library_id: Option<&str>,
) -> Option<super::instance_adopt::AdoptMatch> {
    let sel = super::instance_adopt::resolve_selection_row_with_id(root, repo, revision, file, library_id)?;
    let (root2, path) = (root.to_path_buf(), sel.path.clone());
    let sha = tokio::task::spawn_blocking(move || super::instance_adopt::digest_for_path(&root2, &path))
        .await
        .ok()
        .flatten();
    // Saved split-model records store the total shard bytes, not the selected first shard's size.
    let total_bytes = super::instance_adopt::row_total_bytes(&sel)?;
    let adopted = super::instance_adopt::find_for_row(root, &sel.library_id, Some(total_bytes), sha.as_deref())?;
    // An engine with no saved-instance launch path starts through the ordinary direct path as before.
    if !super::instance_adopt::engine_can_start_instance(&adopted.engine) {
        return None;
    }
    // A migrated record with no build selected (or not following the active build) cannot be
    // adopted by the workbench; letting the ordinary start path handle it avoids a dead end.
    let text = std::fs::read_to_string(root.join("instances").join(format!("{}.json", adopted.alias))).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let has_pin = v["engine"]["version"].as_str().is_some_and(|s| !s.is_empty())
        && v["engine"]["backend"].as_str().is_some_and(|s| !s.is_empty());
    let follows = v["engine"]["follow_active"].as_bool().unwrap_or(false);
    if !has_pin && !follows {
        return None;
    }
    Some(adopted)
}

/// Recheck the row the adopt plan was made for against the live library and its current content
/// digest before starting: a file replaced after the plan is refused, never silently swapped.
async fn verify_plan_row(root: &Path, expected_id: &str, expected_size: Option<u64>, expected_sha: Option<&str>) -> bool {
    let Some((repo, folder, file, _)) = super::instance_adopt::parse_row_id(expected_id) else { return false };
    let revision = plinth_hub::probe::is_commit(&folder).then(|| folder.clone());
    let Some(sel) = super::instance_adopt::resolve_selection_row_with_id(root, &repo, revision.as_deref(), &file, Some(expected_id)) else {
        return false;
    };
    if sel.library_id != expected_id {
        return false;
    }
    // Every shard of a split row must still be present (and unambiguous) at recheck time.
    if super::instance_adopt::row_shard_paths(&sel).is_none() {
        return false;
    }
    if let Some(size) = expected_size {
        if sel.size_bytes != size {
            return false;
        }
    }
    if let Some(expected) = expected_sha.filter(|s| !s.is_empty()) {
        let (r2, p2) = (root.to_path_buf(), sel.path.clone());
        let current = tokio::task::spawn_blocking(move || super::instance_adopt::digest_for_path(&r2, &p2))
            .await
            .ok()
            .flatten();
        if !current.is_some_and(|s| s.eq_ignore_ascii_case(expected)) {
            return false;
        }
    }
    true
}

/// Recheck the adopt plan's approved set of all shards against the live row: exact file names,
/// order, sizes and content digests. A later shard replaced with equal-length bytes or missing
/// makes the old approval fail instead of launching changed weights.
async fn verify_plan_shards(root: &Path, expected_id: &str, expected: &[Value]) -> bool {
    let Some((repo, folder, file, _)) = super::instance_adopt::parse_row_id(expected_id) else { return false };
    let revision = plinth_hub::probe::is_commit(&folder).then(|| folder.clone());
    let Some(sel) = super::instance_adopt::resolve_selection_row_with_id(root, &repo, revision.as_deref(), &file, Some(expected_id)) else {
        return false;
    };
    if sel.library_id != expected_id {
        return false;
    }
    let Some(paths) = super::instance_adopt::row_shard_paths(&sel) else { return false };
    if paths.len() != expected.len() {
        return false;
    }
    for ((file, path), want) in paths.iter().zip(expected) {
        let Some(want_file) = want["file"].as_str() else { return false };
        let Some(want_size) = want["size"].as_u64() else { return false };
        let Some(want_sha) = want["sha256"].as_str().filter(|s| !s.is_empty()) else { return false };
        if want_file != file {
            return false;
        }
        let Ok(meta) = std::fs::metadata(path) else { return false };
        if meta.len() != want_size {
            return false;
        }
        let p2 = path.clone();
        let current = tokio::task::spawn_blocking(move || {
            let before = plinth_runtime::digests::stat(&p2);
            let (sha, n) = plinth_core::hash::sha256_file(&p2).ok()?;
            (before.is_some()
                && before == plinth_runtime::digests::stat(&p2)
                && before.is_some_and(|(size, _)| size == n)
                && n == want_size)
                .then_some(sha)
        })
        .await
        .ok()
        .flatten();
        if !current.is_some_and(|s| s.eq_ignore_ascii_case(want_sha)) {
            return false;
        }
    }
    true
}

fn approved_input_changed(repo: &str, _detail: &str) -> UiErr {
    errors::ui(Code::PlanInputChanged, &[("model", json!(repo))], &[errors::REPREPARE_RETRY])
}

/// Resolve the exact listed row again and reopen the actual engine-selected shard set, without
/// streaming model bytes when the digest record already answers (falling back to a fresh check
/// only when it does not). The host then verifies these shards against the approved SHA-256
/// digests under its operation lock before anything is stopped.
pub(super) fn resolve_confirmed_engine_model(root: &Path, repo: &str, revision: Option<&str>, file: &str, library_id: &str) -> Option<plinth_engines::ModelFiles> {
    let choice = super::library::resolve_listed_model_file(root, repo, revision, file, library_id, super::library::ShardCheck::CachedOnly)
        .or_else(|| super::library::resolve_listed_model_file(root, repo, revision, file, library_id, super::library::ShardCheck::Fresh))?;
    let model = plinth_engines::ModelFiles::from_gguf(&choice.path).ok()?;
    (!model.shards.is_empty()).then_some(model)
}

/// Recheck the exact approved row id and every actual engine-paired shard recorded by the plan:
/// each path must still be the one `ModelFiles::from_gguf` selects (unified case/plain/rename
/// resolver), with the same size and freshly hashed content. Any change refuses with
/// `plan_input_changed` before a healthy backend is stopped, so the person re-confirms a new plan.
async fn verify_resolved_plan_shards(root: &Path, repo: &str, plan: &PlanRec) -> Result<(), UiErr> {
    let Some(approved) = plan.json.get("resolved_shards").and_then(Value::as_array).filter(|a| !a.is_empty()).cloned() else {
        return Ok(());
    };
    let Some(id) = plan.json["library_id"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned) else {
        return Err(approved_input_changed(repo, "the plan has no exact library row id for its resolved shards"));
    };
    let (r, repo2, file, id2) = (root.to_path_buf(), repo.to_string(), plan.file_label.clone(), id);
    tokio::task::spawn_blocking(move || -> Result<(), UiErr> {
        let choice = super::library::resolve_listed_model_file(&r, &repo2, None, &file, &id2, super::library::ShardCheck::Fresh)
            .ok_or_else(|| approved_input_changed(&repo2, "the selected library row is missing or no longer resolves") )?;
        let actual: Vec<PathBuf> = match plinth_engines::ModelFiles::from_gguf(&choice.path) {
            Ok(m) if !m.shards.is_empty() => m.shards,
            _ => vec![choice.path.clone()],
        };
        if actual.len() != approved.len() {
            return Err(approved_input_changed(&repo2, "the engine resolves a different number of shards now"));
        }
        for (path, want) in actual.iter().zip(approved.iter()) {
            let Some(want_path) = want["path"].as_str().filter(|s| !s.is_empty()) else {
                return Err(approved_input_changed(&repo2, "the approved shard record has no path"));
            };
            let want_path = Path::new(want_path);
            let same = path == want_path
                || path.canonicalize().ok().zip(want_path.canonicalize().ok()).is_some_and(|(a, b)| a == b);
            if !same {
                return Err(approved_input_changed(&repo2, "the engine now selects a different shard path"));
            }
            let Some(want_size) = want["size"].as_u64() else {
                return Err(approved_input_changed(&repo2, "the approved shard record has no size"));
            };
            let Some(want_sha) = want["sha256"].as_str().filter(|s| !s.is_empty()) else {
                return Err(approved_input_changed(&repo2, "the approved shard record has no digest"));
            };
            let before = plinth_runtime::digests::stat(path);
            let Ok((sha, n)) = plinth_core::hash::sha256_file(path) else {
                return Err(approved_input_changed(&repo2, "a shard could not be read for verification"));
            };
            let ok = before.is_some()
                && before == plinth_runtime::digests::stat(path)
                && before.is_some_and(|(size, _)| size == n)
                && n == want_size
                && sha.eq_ignore_ascii_case(want_sha);
            if !ok {
                return Err(approved_input_changed(&repo2, "an approved shard's size or content changed after the plan"));
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| UiErr::of(Coded::new(Code::InternalError).with("detail", e.to_string())))??;
    Ok(())
}

async fn plan_q4(app: &Arc<App>, h: &AppHandle, req: &PlanReq, id: plinth_engines::EngineId, hw: &Arc<plinth_runtime::HardwareProfile>, root: &Path, name: String, quant: String, verdict: Value) -> Result<Value, String> {
    plan_q4_with_build(app, h, req, id, hw, root, name, quant, verdict, None).await
}

async fn plan_q4_with_build(app: &Arc<App>, h: &AppHandle, req: &PlanReq, id: plinth_engines::EngineId, hw: &Arc<plinth_runtime::HardwareProfile>, root: &Path, name: String, quant: String, verdict: Value, selected_build: Option<&str>) -> Result<Value, String> {
    let chosen_build = parse_plan_build(id, selected_build)?;
    let file = req.file.clone().unwrap_or_default();
    let listed_id = req.library_id.as_deref().map(str::trim).filter(|id| !id.is_empty()).map(str::to_string);
    let selection = if req.revision.is_none() {
        let (r2, repo2, file2, id2) = (root.to_path_buf(), req.repo.clone(), file.clone(), listed_id.clone());
        let allow_missing_last = id == plinth_engines::EngineId::Strata;
        let local_repo = req.repo.starts_with("local/");
        tokio::task::spawn_blocking(move || match id2 {
            Some(id) if allow_missing_last => super::library::resolve_listed_model_file_allowing_missing_last(&r2, &repo2, None, &file2, &id, super::library::ShardCheck::CachedOrFresh),
            Some(id) => super::library::resolve_listed_model_file(&r2, &repo2, None, &file2, &id, super::library::ShardCheck::CachedOrFresh),
            None if local_repo && !file2.trim().is_empty() => super::library::resolve_named_local_file(&r2, &repo2, &file2),
            None => super::library::resolve_model_file(&r2, &repo2, None, &file2, false),
        })
        .await
        .map_err(|e| e.to_string())?
    } else {
        None
    };
    let model_path = match req.revision.as_deref() {
        Some(revision) => super::library::find_pinned_model_path(root, &req.repo, revision, &file).filter(|path| {
            listed_id.as_deref().is_none_or(|id| {
                let actual = super::hub::split_model_path(root, path).map(|(_, _, id)| id)
                    .or_else(|| plinth_engines::manage::model_id_of_file(&plinth_engines::Library::new(root), path));
                actual.is_some_and(|actual| actual.eq_ignore_ascii_case(id))
            })
        }),
        None => selection.as_ref().map(|choice| choice.path.clone()),
    };
    let Some(model_path) = model_path else {
        return Err(err(Code::PlanNeedsFiles, &[("engine", json!(qeng::label(id)))]));
    };
    // The exact logical row identity the start will carry; a mixed-split source alias has no sidecar row of its own.
    let selected_library_id = selection.as_ref().and_then(|choice| choice.launch_target(&req.repo).map(|(_, id)| id))
        .or_else(|| listed_id.clone());
    let ple_model_id = selected_library_id.clone();
    // The identity mismatch affects unpinned GGUF. Leave the existing native-package and pinned routes alone.
    let selection = selection.filter(|choice| !plinth_hub::probe::is_commit(&choice.revision)
        && choice.path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gguf")));
    let facts = engine_facts(hw);
    let free = free_bytes_for(hw, root);
    let (a, r, mpath, f, h2) = (app.clone(), root.to_path_buf(), model_path.clone(), facts, h.clone());
    let qp = tokio::task::spawn_blocking(move || {
        // A plan is approved by the content of the model files, so the files Plinth has no digest for are read once here (those
        // it imported or downloaded are not), before the plan is made and shown. The read tells the prepare screen which file and
        // which part it is on, and how many bytes of it are done.
        // Resolve the saved PLE choice before opening the model: a Strata GGUF whose last split piece is missing opens
        // through the explicit table only when the headers prove it is a pure compatible PLE table for that piece.
        let ple_opts = qeng::ple_options_with_model(&plinth_engines::Library::new(&r), &r, &mpath, ple_model_id.as_deref(), plinth_engines::adapter::SideInputs::for_engine(id))?;
        let model = qeng::model_files_for_launch(&mpath, id, ple_opts.ple_gguf.as_deref())?;
        let ple_path = ple_opts.ple_gguf.clone();
        let sink = PlanRead { h: h2, shards: model.shards.clone(), ple: ple_path.clone() };
        let read = qeng::resolve_model_for_approval_with_ple(&r, &model, ple_path.as_deref(), &sink);
        if let Err(e) = read {
            sink.finish();
            return Err(e);
        }
        // the plan may read the official Basalt base pack once too (when Plinth holds no digest for it), with the same progress
        let plan = qeng::plan_blocking_for_model_with_build(&a, &r, id, &mpath, ple_model_id.as_deref(), chosen_build.as_ref(), &f, free, &sink);
        sink.finish();
        plan
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|u| u.plain())?;
    let mut pj = qp.json.clone();
    let mut big_json = qp.big.json();
    // A model outside the verified set says so in the same confirmation that asks for the download or the conversion.
    if let Some(w) = pj["warnings"].as_array().and_then(|a| a.first()).cloned() {
        if w["code"].as_str() == Some("qeng_model_unverified") {
            if let Some(r) = big_json["reasons"].as_array_mut() {
                r.insert(0, w);
            }
        }
    }
    // And a GGUF on Basalt is a compatibility route: the notice is part of the confirmation the conversion is approved with.
    if let Some(r) = big_json["reasons"].as_array_mut() {
        for n in pj["notices"].as_array().cloned().unwrap_or_default() {
            r.push(n);
        }
    }
    let mut problems: Vec<Value> = pj["problems"].as_array().cloned().unwrap_or_default();
    if let Some(r) = qp.big.refused() {
        problems.push(r.to_json());
    }
    // a plan whose files have no identity of content cannot be approved (the run would refuse it too)
    if qeng::check_approvable(&json!({ "q4": pj }), &name).is_err() {
        problems.push(Coded::new(Code::PlanInputsUnresolved).with("model", name.clone()).to_json());
    }
    let model_gb = pj["model_gb"].as_f64().unwrap_or(0.0);
    let file_name = selection.as_ref().map(|choice| choice.file.clone()).unwrap_or_else(|| {
        if req.revision.is_some() || native_hub::engine(&file).is_some() { file }
        else { model_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() }
    });
    let local_revision = selection.as_ref().map(|choice| choice.revision.clone())
        .or_else(|| req.revision.clone()).unwrap_or_else(|| "imported".into());
    let install_bytes = qp.big.download_bytes;
    let write_bytes = qp.big.write_bytes;
    // The state and the steps left decide whether the convert step does anything; the bytes are only the cap and the text. An older-rule
    // Basalt pack keeps its body, needs 0 new bytes and still has its checks run again.
    let derived_ready = pj["derived"].is_null() || pj["derived"]["state"] == "ready";
    let id_s = app.next_id("plan");
    let convert_detail = if !qp.needs_prepare {
        m(Code::PlanStepConvertReuse)
    } else if write_bytes == 0 {
        mp(Code::PlanStepConvertRecheck, &[("path", json!(root.display().to_string()))])
    } else {
        mp(Code::PlanStepConvertWrite, &[("approx", json!(pj["write_exact"] != json!(true))), ("size", json!(write_bytes)), ("path", json!(root.display().to_string()))])
    };
    let mut q = pj.clone();
    // The native Strata package the plan prepares (issues #75 and #94): the main pack, the folder its companions belong in,
    // and whether the selection named a companion of the pack instead of the model. The prepare page reads the folder for
    // its "open the model folder" action, and a redirected selection says so in the plan's warnings.
    if id == plinth_engines::EngineId::Strata {
        if let Ok(pkg) = plinth_engines::qwen4::native_package(&model_path) {
            let file_of = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if pkg.redirected() {
                let notice = Coded::new(Code::StrataSidecarChosen)
                    .with("file", file_of(&pkg.selected))
                    .with("kind", plinth_engines::qwen4::sidecar_kind(pkg.selected_role))
                    .with("pack", file_of(&pkg.pack))
                    .with("pack_dir", pkg.root.to_string_lossy().into_owned());
                let list = q["warnings"].as_array_mut();
                match list {
                    Some(list) => list.insert(0, notice.to_json()),
                    None => q["warnings"] = json!([notice.to_json()]),
                }
            }
            q["native_package"] = json!({
                "pack": pkg.pack.to_string_lossy(),
                "dir": pkg.root.to_string_lossy(),
                "selected": pkg.selected.to_string_lossy(),
                "redirected": pkg.redirected(),
                "tokenizer_dir": pkg.tokenizer.clone().map(|d| d.to_string_lossy().into_owned()).unwrap_or_else(|| pkg.root.join("tokenizer").to_string_lossy().into_owned()),
                "ple": pkg.ple.as_ref().map(|p| p.to_string_lossy().into_owned()),
                "missing_ple": pkg.ple.is_none(),
                "missing_tokenizer": pkg.missing_tokenizer(),
            });
        }
    }
    pj = json!({
        "id": id_s, "repo": req.repo, "name": name, "file": file_name, "quant": quant, "engine": id.as_str(), "engine_name": qeng::label(id),
        "library_root": root.to_string_lossy(), "source_exact_row": selection.is_some(), "library_id": selected_library_id, "downloads": [{ "name": file_name, "size_gb": model_gb, "reuse": true }],
        // A Q4 plan's model files are already local (download or import); its engine install stays
        // on its own path. No model download source is offered here (issue #80).
        "source_order": "huggingface_only", "source_plan": [],
        "download_gb": gb(install_bytes), "reuse_gb": model_gb, "disk_needed_gb": gb(install_bytes + write_bytes), "free_gb": free.map(gb),
        "ok": problems.is_empty(), "problems": problems, "needs_convert": qp.needs_prepare, "convert_ready": derived_ready, "verdict": verdict,
        "engine_install": q["engine_install"], "confirm": big_json, "selected_build": q["selected_build"], "q4": q,
        // What this PC's own copy of the model says about pictures, and what a run of it would say (issue #282): the
        // request is the model's own files with the saved choice, the run's answer is unknown until something runs.
        "multimodal": plan_multimodal(root, &req.repo, &file_name),
        "run_vision": plan_run_vision(&plan_multimodal(root, &req.repo, &file_name)),
        "steps": [
            { "key": "check", "label_key": "prepare.step.check", "detail": m(Code::PlanStepCheckQ4) },
            { "key": "download", "label_key": "prepare.step.install", "detail": if install_bytes == 0 { m(Code::PlanStepEngineReady) } else { mp(Code::PlanStepEngineDownload, &[("size", json!(install_bytes))]) } },
            { "key": "convert", "label_key": "prepare.step.convert", "detail": convert_detail },
            { "key": "launch", "label_key": "prepare.step.launch", "detail": m(Code::PlanStepLaunch) },
        ],
    });
    let resolved_shards = {
        let (r3, repo3, rev3, p3) = (root.to_path_buf(), req.repo.clone(), local_revision.clone(), model_path.clone());
        tokio::task::spawn_blocking(move || resolved_shard_rows(&r3, &repo3, &rev3, &p3)).await.ok().flatten()
    };
    if let Some(shards) = &resolved_shards {
        if let Some(first_shard) = shards.first() {
            pj["resolved_path"] = first_shard["path"].clone();
            pj["resolved_sha256"] = first_shard["sha256"].clone();
        }
        pj["resolved_shards"] = json!(shards);
    }
    app.plans.lock().unwrap().insert(
        id_s.clone(),
        PlanRec { id: id_s, repo: req.repo.clone(), revision: local_revision, file_label: file_name, engine: id.as_str().into(), library_root: root.to_path_buf(), files: vec![], json: pj.clone() },
    );
    Ok(pj)
}

#[cfg(test)]
mod tests {
    mod poly_workbench;
    use super::*;
    use crate::real::{instances, settings};
    use plinth_core::msg::HasCode as _;
    use plinth_engines::adapter::{EngineAdapter, NoProgress, Progress};
    use plinth_engines::contract::Engine as _;
    use plinth_engines::hardware::{Devices, HardwareFacts};
    use plinth_engines::host::LoadOrigin;
    use plinth_engines::runner::RunnerState;
    use plinth_engines::types::{Backend, BuildRef, Endpoint, FoundBuild, InstallMode, InstalledBuild, LaunchOptions, LaunchSpec, ModelFiles, PrepPlan, Prepared, Preset, Support, SupportLevel, Tuning};
    use plinth_engines::types::PresetId;

    #[test]
    fn native_hub_plan_refuses_only_unpreparable_ninfer_start_until_build_exists() {
        let missing = json!({ "installed": false, "launch_ready": false, "preparable": false, "selected_build": null });
        let problems = native_missing_engine_problems(plinth_engines::EngineId::Ninfer, &missing);
        assert_eq!(problems.len(), 1);
        assert_eq!(problems[0]["code"], json!("qeng_ninfer_missing"));
        assert_eq!(problems[0]["params"]["engine"], json!("NInfer"));
        let installed = json!({ "installed": true, "launch_ready": true, "preparable": true, "selected_build": { "version": "120a" } });
        assert!(native_missing_engine_problems(plinth_engines::EngineId::Ninfer, &installed).is_empty());
        let discoverable = json!({ "installed": false, "launch_ready": false, "preparable": true, "selected_build": null });
        assert!(native_missing_engine_problems(plinth_engines::EngineId::Ninfer, &discoverable).is_empty(), "a discoverable build is imported by qeng::run after download");
        assert!(native_missing_engine_problems(plinth_engines::EngineId::Strata, &missing).is_empty());
        let selection_problem = Coded::new(Code::NoBuild).with("engine", json!("NInfer")).to_json();
        let refused = json!({
            "installed": false, "launch_ready": false, "preparable": false, "selected_build": null,
            "selection_problem": selection_problem.clone(),
        });
        assert_eq!(
            native_missing_engine_problems(plinth_engines::EngineId::Ninfer, &refused),
            vec![selection_problem.clone()],
            "an unresolved explicit build or broken pointer is kept as the start refusal only, without another NInfer problem"
        );
        assert_eq!(
            native_missing_engine_problems(plinth_engines::EngineId::Strata, &refused),
            vec![selection_problem],
            "the start-only refusal is kept for every native pack engine"
        );
    }

    #[test]
    fn each_shard_keeps_its_latest_source_through_verification() {
        let mut a = FileRoute::default();
        let mut b = FileRoute::default();
        assert_eq!(a.observe(Some("hf")), (Some("hf".into()), false));
        assert_eq!(b.observe(None), (None, false));
        assert_eq!(b.observe(Some("ms")), (Some("ms".into()), false));
        a.observe(Some("mirror"));
        assert_eq!(a.observe(None), (Some("mirror".into()), true));
        assert_eq!(b.observe(None), (Some("ms".into()), false));
    }

    #[tokio::test]
    async fn approved_plan_cannot_switch_the_library_during_audio_start() {
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        let current = d.path().join("current");
        let other = d.path().join("other");
        std::fs::create_dir(&current).unwrap();
        std::fs::create_dir(&other).unwrap();
        app.settings.lock().unwrap().active_library = Some(current.clone());
        let launch = app.audio_library.read().await;
        assert!(remember_plan_library(&app, &other).await.is_err());
        assert!(remember_plan_library(&app, &current).await.is_ok());
        assert_eq!(app.settings().active_library.as_ref(), Some(&current));
        drop(launch);
        assert!(remember_plan_library(&app, &other).await.is_ok());
        assert_eq!(app.settings().active_library, Some(other));
    }

    #[test]
    fn smart_source_requires_an_unchanged_unlocked_public_plan() {
        let mut settings = plinth_runtime::Settings::default();
        settings.smart_source = true;
        settings.source_order = plinth_runtime::download::SourceOrder::HuggingFaceFirst;
        let endpoints = settings.source_plan();
        let p = json!({
            "smart_source_commit": "a".repeat(40), "source_explicit": false, "source_locked": false,
            "source_authority": "huggingface", "source_authority_endpoint": endpoints[0].endpoint,
            "source_plan": endpoints.iter().map(|ep| json!({"kind":ep.kind.as_str(),"endpoint":ep.endpoint})).collect::<Vec<_>>(),
            "downloads": [{"name":"stored.gguf","reuse":true},{"name":"small.gguf","reuse":false},{"name":"model.gguf","reuse":false}]
        });
        let files = vec![("model.gguf".into(), 64 << 20, Some("a".repeat(64))),
            ("stored.gguf".into(), 64 << 20, Some("b".repeat(64))), ("small.gguf".into(), 1024, Some("c".repeat(64)))];
        // Cached and eligible rows can be interleaved differently from the transfer list.
        let cfg = model_download_config(&settings,&p,&files,false);
        assert!(cfg.smart_authority.is_some());
        assert_eq!(cfg.smart_source_files, ["model.gguf"]);
        for key in ["source_locked", "source_explicit", "smart_source_commit", "source_plan", "source_authority_endpoint"] {
            let mut denied = p.clone();
            denied[key] = json!(true);
            let cfg = model_download_config(&settings,&denied,&files,false);
            assert!(cfg.smart_authority.is_none() && cfg.smart_source_files.is_empty());
        }
        settings.endpoints.reverse();
        assert!(model_download_config(&settings,&p,&files,false).smart_source_files.is_empty());
    }
    use plinth_engines::adapter::ProgressEvent;

    /// Issue #228: the phase the page shows is the downloader's own state, and a switching event carries the whole note
    /// (which endpoint failed, why, and the one being tried next) instead of a sentence of its own.
    #[test]
    fn a_download_event_maps_to_the_phase_the_runtime_reports() {
        let ev = |state: TaskState, message: Option<Coded>| TaskProgress {
            task_id: "download:o/r:main:a.gguf".into(),
            kind: plinth_runtime::progress::TaskKind::Download,
            state,
            label: "o/r/a.gguf".into(),
            bytes_done: 10,
            bytes_total: 100,
            rate_bps: 5,
            eta_secs: Some(18),
            endpoint: Some("https://hf-mirror.com".into()),
            message,
        };
        for (state, want) in [
            (TaskState::Queued, "queued"),
            (TaskState::Starting, "connecting"),
            (TaskState::Downloading, "downloading"),
            (TaskState::Paused, "paused"),
            (TaskState::Verifying, "verifying"),
            (TaskState::Importing, "importing"),
        ] {
            let (phase, retry) = download_phase(&ev(state, None));
            assert_eq!(phase, want, "{state:?}");
            assert!(retry.is_none(), "{state:?}");
        }
        // A note that says an endpoint failed and another is being tried is a retry, not a plain transfer.
        let switching = Coded::new(Code::ProgressSwitching)
            .with("from", "hf-mirror.com")
            .with("reason", "HTTP 404")
            .with("to", "huggingface.co");
        let (phase, retry) = download_phase(&ev(TaskState::Downloading, Some(switching.clone())));
        assert_eq!(phase, "retrying");
        let retry = retry.expect("the retry note");
        assert_eq!(retry["from"], "hf-mirror.com");
        assert_eq!(retry["to"], "huggingface.co");
        assert_eq!(retry["reason"], "HTTP 404");
        // A note that is not about switching (the verifying/storing notes) stays the phase the state names.
        let verifying = Coded::new(Code::ProgressVerifying);
        assert_eq!(download_phase(&ev(TaskState::Verifying, Some(verifying))).0, "verifying");
    }

    #[test]
    fn a_plan_read_of_a_chosen_ple_table_names_the_file_it_is_reading() {
        let ple = Path::new(r"D:\models\chosen-ple.gguf");
        let e = ProgressEvent { task: "hash ple".into(), done_bytes: 50, total_bytes: Some(200), message: None };
        let p = plan_ple_read_event(&e, Some(ple)).expect("the chosen PLE read has a progress line");
        assert_eq!(p["kind"], "plan");
        assert_eq!(p["state"], "running");
        assert_eq!(p["file"], "chosen-ple.gguf");
        assert_eq!(p["pct"], 0.25);
        assert!(plan_ple_read_event(&e, None).is_none());
        let other = ProgressEvent { task: "hash weights:shard-1".into(), done_bytes: 1, total_bytes: Some(2), message: None };
        assert!(plan_ple_read_event(&other, Some(ple)).is_none());
    }

    #[test]
    fn a_plan_read_of_a_multi_part_model_says_which_file_and_part_it_is_on() {
        let shards: Vec<PathBuf> = ["m-00001-of-00003.gguf", "m-00002-of-00003.gguf", "m-00003-of-00003.gguf"].iter().map(|n| Path::new(r"D:\models").join(n)).collect();        let e = ProgressEvent { task: "hash weights:shard-2".into(), done_bytes: 50, total_bytes: Some(200), message: Some("Computing the SHA-256 of m-00002-of-00003.gguf".into()) };
        let p = plan_read_event(&e, &shards).expect("a part of this set has a progress line");
        assert_eq!(p["kind"], "plan");
        assert_eq!(p["state"], "running");
        assert_eq!(p["file"], "m-00002-of-00003.gguf");
        assert_eq!(p["part"], 2);
        assert_eq!(p["parts"], 3);
        assert_eq!(p["bytes_done"], 50);
        assert_eq!(p["bytes_total"], 200);
        assert_eq!(p["pct"], 0.25);
        // a first part at the start, and the end of a read
        let first = ProgressEvent { task: "hash weights:shard-1".into(), done_bytes: 0, total_bytes: Some(100), message: None };
        assert_eq!(plan_read_event(&first, &shards).unwrap()["pct"], 0.0);
        let done = ProgressEvent { task: "hash weights:shard-1".into(), done_bytes: 100, total_bytes: Some(100), message: None };
        assert_eq!(plan_read_event(&done, &shards).unwrap()["pct"], 1.0);
        // events of other steps, and parts this set does not have, are not shown as a plan read
        let other = ProgressEvent { task: "convert strata".into(), done_bytes: 1, total_bytes: None, message: None };
        assert!(plan_read_event(&other, &shards).is_none());
        assert!(plan_read_event(&e, &shards[..1]).is_none(), "there is no part 2 in a one-part set");
        assert!(plan_read_event(&ProgressEvent { task: "hash weights:shard-0".into(), done_bytes: 0, total_bytes: None, message: None }, &shards).is_none());
    }

    /// The plan's multimodal state (issue #73): a vision model whose repository ships a projector the plan
    /// would download is fetchable and not present; one already reused is present; a native pack never
    /// becomes a projector warning.
    #[test]
    fn the_plan_carries_a_fetchable_projector_for_a_vision_model_and_none_for_a_native_pack() {
        let weights = vec![("vision-Q4_K_M.gguf".to_string(), 100u64, None)];
        let card = json!({
            "multimodal": { "understands_images": true, "turned_off": false, "projector_present": false, "projector_fetchable": false, "kind": "projector" },
            "projector_file": "mmproj-vision-F16.gguf", "projector_bytes": 600, "projector_sha256": "aa",
        });
        assert_eq!(projector_for_plan(&card, &weights), Some(("mmproj-vision-F16.gguf".to_string(), 600, Some("aa".to_string()))));
        let with = with_projector_file(weights.clone(), &card);
        assert_eq!(with.len(), 2, "the projector joins the plan's downloads through the existing path");
        let downloads = vec![json!({ "name": "vision-Q4_K_M.gguf", "reuse": true }), json!({ "name": "mmproj-vision-F16.gguf", "reuse": false })];
        let state = multimodal_state_for_plan(&card, &downloads);
        assert_eq!(state["understands_images"], json!(true), "{state}");
        assert_eq!(state["projector_fetchable"], json!(true), "{state}");
        assert_eq!(state["projector_present"], json!(false), "{state}");
        let downloads = vec![json!({ "name": "mmproj-vision-F16.gguf", "reuse": true })];
        let state = multimodal_state_for_plan(&card, &downloads);
        assert_eq!(state["projector_present"], json!(true), "{state}");

        // a native pack: no projector file, whatever the card says about the repository
        let pack_card = json!({
            "multimodal": { "understands_images": true, "turned_off": false, "projector_present": false, "projector_fetchable": false, "kind": "native_pack" },
            "projector_file": "mmproj-x.gguf", "projector_bytes": 1,
        });
        assert_eq!(projector_for_plan(&pack_card, &weights), None, "a native pack never warns about a projector");
        // a text model whose repository happens to ship an mmproj: no offer either
        let text_card = json!({
            "multimodal": { "understands_images": false, "kind": "projector" },
            "projector_file": "mmproj-x.gguf", "projector_bytes": 1,
        });
        assert_eq!(projector_for_plan(&text_card, &weights), None);
    }

    /// #289's next question, on the real start: `plan_root_gone` is exactly "the plan's folder is not a folder when the
    /// run starts". Choosing a folder the disk cannot hold is refused at the choice itself; choosing a normal new nested
    /// subfolder makes it; an unknown free figure is never a reason to refuse; and a folder that disappears between the
    /// plan and the start is refused, with a new location recovering. Everything runs on temporary folders and a drive
    /// letter this machine does not have: no real library, setting, credential or user folder is read or written.
    #[tokio::test]
    async fn a_start_refuses_only_a_folder_that_is_gone_and_a_new_location_recovers() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        // 1. A folder on a disk that is not there is refused at the choice, and the library in use does not change.
        #[cfg(windows)]
        {
            let Some(letter) = ('C'..='Z').find(|c| !Path::new(&format!("{c}:\\")).exists()) else { return };
            let missing = PathBuf::from(format!("{letter}:\\Plinth"));
            assert_eq!(app.settings().active_library, None, "the test begins with no location");
            let refused = crate::real::settings::set(&app, json!({ "library_root": missing })).await;
            assert!(refused.is_err(), "a folder on a disk that is not there is refused when it is chosen: {refused:?}");
            assert_eq!(app.settings().active_library, None, "and nothing was made the library");
            let gone: Value = serde_json::from_str(&check_plan_root(&missing).expect_err("a start into that folder is refused too")).unwrap();
            assert_eq!(gone["code"], "plan_root_gone");
            assert_eq!(gone["params"]["path"], json!(missing.display().to_string()), "the refusal names the folder: {gone}");
        }
        // 2. Choosing a new, nested folder makes it (the normal path), and its start passes with no space measured.
        let first = d.path().join("first").join("Plinth");
        let saved = crate::real::settings::set(&app, json!({ "library_root": first })).await.expect("a new subfolder is a location");
        assert!(first.is_dir(), "the choice made the folder layout: {}", first.display());
        assert_eq!(PathBuf::from(saved["library_root"].as_str().unwrap()), plinth_runtime::library::resolved_display(&first));
        let plan = PlanRec {
            id: "plan-1".into(), repo: "local/proof".into(), revision: "imported".into(), file_label: "x.gguf".into(),
            engine: "llama_cpp".into(), library_root: first.clone(), files: vec![],
            json: json!({ "free_gb": null, "confirm": {} }),
        };
        check_plan_root(&plan.library_root).expect("an existing folder starts, whatever the space reading");
        // 3. The disk goes away between the plan and the start (here the folder is removed): the start is refused, before
        // any task exists.
        std::fs::remove_dir_all(&first).unwrap();
        let refused: Value = serde_json::from_str(&check_plan_root(&plan.library_root).expect_err("the folder is gone: the start is refused")).unwrap();
        assert_eq!(refused["code"], "plan_root_gone");
        assert_eq!(refused["params"]["path"], json!(first.display().to_string()));
        assert!(app.tasks.lock().unwrap().is_empty(), "a refused plan registered no task");
        // 4. Recovery: another location is chosen and made, and its start passes.
        let second = d.path().join("second").join("Plinth");
        crate::real::settings::set(&app, json!({ "library_root": second })).await.expect("another location is chosen");
        let recovered = PlanRec { library_root: second, ..plan };
        check_plan_root(&recovered.library_root).expect("the new location's start passes");
    }

    /// Adoption persists the selected row's content identity in the plan and rechecks the live
    /// row before starting: a same-path, same-size replacement after the plan is refused.
    #[tokio::test]
    async fn an_adopt_plan_rechecks_the_selected_rows_current_content_before_start() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("lib");
        let dir = root.join("models/local/LocalModel/imported");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("model.gguf");
        std::fs::write(&file, b"GGUF-version-A").unwrap();
        let id = "local/LocalModel/imported/model.gguf";
        let size = b"GGUF-version-A".len() as u64;
        let sha_a = plinth_core::hash::sha256_file(&file).unwrap().0;
        assert!(verify_plan_row(&root, id, Some(size), Some(&sha_a)).await, "the planned row and digest verify");
        std::fs::write(&file, b"GGUF-version-B").unwrap();
        let sha_b = plinth_core::hash::sha256_file(&file).unwrap().0;
        assert_eq!(sha_a.len(), sha_b.len());
        assert!(!verify_plan_row(&root, id, Some(size), Some(&sha_a)).await, "replaced bytes are refused before start");
        assert!(verify_plan_row(&root, id, Some(size), Some(&sha_b)).await, "a new plan for the new bytes verifies");
    }

    fn put_saved_instance_for_test(root: &Path, alias: &str, library_id: &str, name: &str, size: u64, sha: Option<&str>) {
        put_saved_engine_instance_for_test(
            root, alias, library_id, name, size, sha,
            plinth_engines::instances::EngineRef::new(plinth_engines::types::EngineId::LlamaCpp, "0.1.66", plinth_engines::types::Backend::Cuda13, None),
        );
    }

    fn put_saved_engine_instance_for_test(
        root: &Path, alias: &str, library_id: &str, name: &str, size: u64, sha: Option<&str>,
        engine: plinth_engines::instances::EngineRef,
    ) {
        let lib = plinth_engines::Library::new(root);
        let def = plinth_engines::instances::Instance::new(
            alias,
            None,
            engine,
            plinth_engines::instances::ModelRef {
                sha256: sha.map(str::to_string),
                library_id: library_id.to_string(),
                name: name.to_string(),
                size_bytes: size,
                shards: 1,
            },
            plinth_engines::instances::LaunchParams { preset: plinth_engines::types::PresetId::Balanced, ..Default::default() },
        );
        plinth_engines::instances::InstanceStore::new(&lib).put(&def).unwrap();
    }

    fn put_ninfer_build_for_test(root: &Path, version: &str, backend: Backend) {
        let dir = root.join("engines").join("ninfer").join(format!("{version}-{}", backend.as_str()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ninfer-serve.exe"), format!("fixture {version} {backend:?}")).unwrap();
        let meta = plinth_engines::engine_build::BuildMeta {
            build: BuildRef { engine: plinth_engines::EngineId::Ninfer, version: version.into(), backend },
            commit: None,
            server_exe_rel: PathBuf::from("ninfer-serve.exe"),
            linked_components: vec![], external_components: vec![], library_components: vec![],
            imported_from: root.join("fixtures").join(version),
        };
        plinth_engines::engine_build::write_engine_json(&dir, &meta, plinth_engines::InstallMode::Referenced, false).unwrap();
    }

    fn put_local_model_for_test(root: &Path) -> (&'static str, u64, String) {
        let dir = root.join("models/acme/build/main");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("model.gguf");
        std::fs::write(&file, b"GGUF-build").unwrap();
        ("acme/build/main/model.gguf", b"GGUF-build".len() as u64, plinth_core::hash::sha256_file(&file).unwrap().0)
    }

    fn saved_adopt_match_for_test(root: &Path, id: &str, size: u64, sha: &str) -> crate::real::instance_adopt::AdoptMatch {
        let sel = crate::real::instance_adopt::resolve_selection_row(root, "acme/build", None, "model.gguf").expect("row resolves");
        crate::real::instance_adopt::find_for_row(root, id, Some(size), Some(sha))
            .unwrap_or_else(|| panic!("saved instance matches row {id} ({})", sel.library_id))
    }

    #[test]
    fn an_explicit_build_choice_skips_a_saved_instance_pinned_to_another_build() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        put_ninfer_build_for_test(&root, "2025.1", Backend::Cuda13);
        put_ninfer_build_for_test(&root, "2025.2", Backend::Cuda13);
        let (id, size, sha) = put_local_model_for_test(&root);
        put_saved_engine_instance_for_test(
            &root, "saved-a", id, "model.gguf", size, Some(&sha),
            plinth_engines::instances::EngineRef::new(plinth_engines::types::EngineId::Ninfer, "2025.1", Backend::Cuda13, None),
        );
        let adopted = saved_adopt_match_for_test(&root, id, size, &sha);
        assert!(adoption_allows_selected_build(&root, &adopted, None), "no explicit choice keeps adopting the saved instance");
        assert!(adoption_allows_selected_build(&root, &adopted, Some("2025.1-cuda13")), "the saved build still matches its own selection");
        assert!(!adoption_allows_selected_build(&root, &adopted, Some("2025.2-cuda13")), "selecting another build must skip adoption instead of reusing build A");
        assert!(!adoption_allows_selected_build(&root, &adopted, Some("not-a-build")), "an invalid explicit selection must not fall back to adoption");
    }

    #[test]
    fn an_explicit_selection_bypasses_a_follow_active_saved_instance() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        put_ninfer_build_for_test(&root, "2025.1", Backend::Cuda13);
        put_ninfer_build_for_test(&root, "2025.2", Backend::Cuda13);
        let (id, size, sha) = put_local_model_for_test(&root);
        put_saved_engine_instance_for_test(
            &root, "follow", id, "model.gguf", size, Some(&sha),
            plinth_engines::instances::EngineRef::follow_active(plinth_engines::types::EngineId::Ninfer),
        );
        let adopted = saved_adopt_match_for_test(&root, id, size, &sha);
        let lib = plinth_engines::Library::new(&root);
        plinth_engines::active::write(&lib, plinth_engines::EngineId::Ninfer, "2025.2-cuda13", None, "test").unwrap();
        assert!(adoption_allows_selected_build(&root, &adopted, None),
            "without an explicit choice a follow-active instance is still adopted");
        assert!(!adoption_allows_selected_build(&root, &adopted, Some("2025.2-cuda13")),
            "an explicit choice bypasses follow-active adoption so a later active switch cannot override it");
        assert!(!adoption_allows_selected_build(&root, &adopted, Some("2025.1-cuda13")));
        plinth_engines::active::write(&lib, plinth_engines::EngineId::Ninfer, "2025.1-cuda13", None, "test").unwrap();
        assert!(!adoption_allows_selected_build(&root, &adopted, Some("2025.1-cuda13")));
        assert!(!adoption_allows_selected_build(&root, &adopted, Some("2025.2-cuda13")));
    }

    #[test]
    fn prepare_adoption_skips_engines_with_no_saved_instance_launch_path() {
        for (name, engine, expected) in [
            ("strata", plinth_engines::EngineId::Strata, false),
            ("ninfer", plinth_engines::EngineId::Ninfer, false),
            ("llama_cpp", plinth_engines::EngineId::LlamaCpp, true),
        ] {
            let t = tempfile::tempdir().unwrap();
            let root = t.path().join(format!("lib-{name}"));
            let (id, size, sha) = put_local_model_for_test(&root);
            put_saved_engine_instance_for_test(
                &root, &format!("saved-{name}"), id, "model.gguf", size, Some(&sha),
                plinth_engines::instances::EngineRef::new(engine, "0.1.83", Backend::Cpu, None),
            );
            let adopted = saved_adopt_match_for_test(&root, id, size, &sha);
            assert_eq!(
                adoption_allowed_for_plan(&root, &adopted, None, None),
                expected,
                "{name}: a saved instance is adopted only when its engine has an instance launch path"
            );
            if !expected {
                assert!(!adoption_allowed_for_plan(&root, &adopted, Some(engine.as_str()), None),
                    "{name}: an explicit engine choice must not adopt an engine with no launch path either");
            }
        }
    }

    #[test]
    fn a_saved_instance_with_a_missing_build_is_never_adopted_for_an_explicit_choice() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        put_ninfer_build_for_test(&root, "2025.2", Backend::Cuda13);
        let (id, size, sha) = put_local_model_for_test(&root);
        put_saved_engine_instance_for_test(
            &root, "saved-gone", id, "model.gguf", size, Some(&sha),
            plinth_engines::instances::EngineRef::new(plinth_engines::types::EngineId::Ninfer, "2024.9", Backend::Cuda13, None),
        );
        let adopted = saved_adopt_match_for_test(&root, id, size, &sha);
        assert!(!adoption_allows_selected_build(&root, &adopted, Some("2024.9-cuda13")), "a missing pinned build must reach the ordinary plan's refusal");
        assert!(!adoption_allows_selected_build(&root, &adopted, Some("2025.2-cuda13")), "another build must not adopt the missing one");
    }

    /// Studio adoption of a saved split GGUF instance uses the row's total shard bytes, which is
    /// what the instance record stores; the first shard's own size alone must not skip the match.
    #[tokio::test]
    async fn studio_adopts_a_saved_split_instance_by_total_row_bytes() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let dir = root.join("models/acme/split/main");
        std::fs::create_dir_all(&dir).unwrap();
        let first = dir.join("model-00001-of-00002.gguf");
        let second = dir.join("model-00002-of-00002.gguf");
        std::fs::write(&first, b"AAAA").unwrap();
        std::fs::write(&second, b"BBBB").unwrap();
        let id = "acme/split/main/model-00001-of-00002.gguf";
        let sha = plinth_core::hash::sha256_file(&first).unwrap().0;
        put_saved_instance_for_test(&root, "split-instance", id, "model-00001-of-00002.gguf", 8, Some(&sha));
        let matched = match_instance_for(&root, "acme/split", "model-00001-of-00002.gguf", None, Some(id)).await;
        assert_eq!(matched.expect("the exact split row adopts its saved instance by total row bytes").alias, "split-instance");
    }

    /// Regression for the Hub reuse contradiction: a Hub listing digest matching the saved record
    /// must not make the plan adopt that record while the live local row's bytes fail the same
    /// plan's `verify_plan_row` recheck before start.
    #[tokio::test]
    async fn hub_reuse_plan_does_not_adopt_a_record_the_start_recheck_rejects() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let dir = root.join("models/acme/hub/main");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("model.gguf");
        std::fs::write(&file, b"GGUF-live-B").unwrap();
        let size = 11u64;
        let id = "acme/hub/main/model.gguf";
        let live_sha = plinth_core::hash::sha256_file(&file).unwrap().0;
        let hub_sha = "a".repeat(64);
        assert_ne!(live_sha, hub_sha);
        put_saved_instance_for_test(&root, "hub-instance", id, "model.gguf", size, Some(&hub_sha));
        let sel = crate::real::instance_adopt::resolve_selection_row(&root, "acme/hub", None, "model.gguf").unwrap();
        let adopted = adopt_live_hub_match(&root, &sel, Some(size), Some(&hub_sha)).await;
        let recheck = verify_plan_row(&root, id, Some(size), Some(&hub_sha)).await;
        assert!(adopted.is_none(), "the Hub reuse path must not adopt {:?} while the live row fails its own start recheck", adopted.map(|a| a.alias));
        assert!(!recheck, "the replaced live bytes are refused by the start recheck");
        assert!(!live_row_matches_selection(&root, &sel, Some(size), Some(&hub_sha)).await);
        // The same flow still adopts when the Hub listing identity is exactly what is on disk.
        let root2 = t.path().join("lib2");
        let dir2 = root2.join("models/acme/hub/main");
        std::fs::create_dir_all(&dir2).unwrap();
        std::fs::write(dir2.join("model.gguf"), b"GGUF-live-B").unwrap();
        put_saved_instance_for_test(&root2, "hub-instance", id, "model.gguf", size, Some(&live_sha));
        let sel2 = crate::real::instance_adopt::resolve_selection_row(&root2, "acme/hub", None, "model.gguf").unwrap();
        let good = adopt_live_hub_match(&root2, &sel2, Some(size), Some(&live_sha)).await;
        assert_eq!(good.expect("a matching live Hub row still adopts its recorded instance").alias, "hub-instance");
        assert!(verify_plan_row(&root2, id, Some(size), Some(&live_sha)).await);
    }

    /// A prepare start must read the row the run just wrote, even when the plan's revision is a folder name and not a
    /// commit: the old unpinned lookup answers `main` first, so both start call sites now carry the listing's file id.
    #[test]
    fn the_prepare_pages_start_keeps_the_row_it_just_wrote() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("lib");
        for (folder, byte) in [("main", 1u8), ("v2", 2u8)] {
            let dir = root.join("models/acme/versions").join(folder);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("model-Q8_0.gguf"), [byte; 4096]).unwrap();
        }
        let v2 = root.join("models/acme/versions/v2/model-Q8_0.gguf");
        let lib = plinth_runtime::Library::open(root.clone()).unwrap();
        let id = row_id_of(&lib, &v2).expect("the file this run wrote is a listed file");
        assert_eq!(id, "acme/versions/v2/model-Q8_0.gguf");
        // Red for the old call: no identity means main, which is not the row this run wrote.
        let old = crate::real::library::resolve_choice(&root, "acme/versions", None, "model-Q8_0.gguf", None).1.unwrap();
        assert_eq!(old, root.join("models/acme/versions/main/model-Q8_0.gguf"));
        // Green: the id the start now carries answers the v2 file and nothing else.
        assert_eq!(crate::real::library::resolve_choice(&root, "acme/versions", None, "model-Q8_0.gguf", Some(&id)).1.unwrap(), v2);
        // The native/other-engine path looks the plan's folder up by its own identity too.
        assert_eq!(crate::real::library::find_model_path_at(&root, "acme/versions", Some("v2"), "model-Q8_0.gguf").unwrap(), v2);
    }

    #[tokio::test]
    async fn split_adopt_plan_binds_later_shards() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let dir = root.join("models/acme/split/main");
        std::fs::create_dir_all(&dir).unwrap();
        let first = dir.join("model-00001-of-00002.gguf");
        let second = dir.join("model-00002-of-00002.gguf");
        std::fs::write(&first, b"AAAA").unwrap();
        std::fs::write(&second, b"BBBB").unwrap();
        let id = "acme/split/main/model-00001-of-00002.gguf";
        let first_sha = plinth_core::hash::sha256_file(&first).unwrap().0;
        put_saved_instance_for_test(&root, "split-instance", id, "model-00001-of-00002.gguf", 8, Some(&first_sha));
        let sel = crate::real::instance_adopt::resolve_selection_row(&root, "acme/split", None, "model-00001-of-00002.gguf").unwrap();
        let adopted = crate::real::instance_adopt::find_for_row(&root, id, Some(8), Some(&first_sha)).expect("split record matches total bytes and first digest");
        let app = Arc::new(App::for_test(t.path()));
        let req = PlanReq {
            repo: "local/split".into(),
            file: None,
            engine: None,
            library_root: Some(root.display().to_string()),
            revision: None,
            smart_source_commit: None,
            source: None,
            library_id: Some(id.into()),
            download_projector: false,
        };
        let files = vec![("model-00001-of-00002.gguf".to_string(), 4u64, Some(first_sha.clone()))];
        let shards = snapshot_adopt_shards(&root, &sel).await.expect("all shards snapshot");
        assert_eq!(shards.len(), 2, "the approval binds every shard: {shards:?}");
        let plan = plan_adopt(&app, &req, &root, &json!({}), &files, "split".into(), "Q4".into(), &adopted, &sel, Some(8), Some(&first_sha), &shards);
        let expected_shards = plan["adopt_shards"].as_array().cloned().expect("adopt_shards persisted");
        let expected_row = plan["adopt_row_bytes"].as_u64().or_else(|| plan["adopt_size_bytes"].as_u64());
        let expected_sha = plan["adopt_sha256"].as_str().map(str::to_string);
        assert!(verify_plan_shards(&root, id, &expected_shards).await, "unchanged shards verify");
        // Equal-length replacement of the later shard: the old approval must not verify.
        std::fs::write(&second, b"CCCC").unwrap();
        assert!(!verify_plan_shards(&root, id, &expected_shards).await, "replaced later shard must not reuse the old approval");
        // A fresh plan for the new bytes does verify.
        let fresh = snapshot_adopt_shards(&root, &sel).await.expect("fresh snapshot");
        assert!(verify_plan_shards(&root, id, &fresh).await, "a new plan for the new bytes verifies");
        // Missing later shard: neither the old approval nor a fresh snapshot is usable.
        std::fs::remove_file(&second).unwrap();
        assert!(!verify_plan_shards(&root, id, &expected_shards).await, "missing later shard must not reuse the old approval");
        assert!(!verify_plan_shards(&root, id, &fresh).await, "missing later shard cannot form a new approval");
        assert!(snapshot_adopt_shards(&root, &sel).await.is_none(), "incomplete split is not adoptable");
        assert!(!verify_plan_row(&root, id, expected_row, expected_sha.as_deref()).await, "missing later shard fails the row recheck too");
    }
    /// Red for r4966929559: the adopt plan must persist the approved definition/config
    /// snapshot, not only the row id and shard bytes, so a config change after approval is refused.
    #[tokio::test]
    async fn adopt_plan_records_the_approved_definition_config_snapshot() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let dir = root.join("models/acme/config/main");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("model.gguf");
        std::fs::write(&file, b"GGUF").unwrap();
        let id = "acme/config/main/model.gguf";
        put_saved_instance_for_test(&root, "alpha", id, "model.gguf", 4, None);
        let sel = crate::real::instance_adopt::resolve_selection_row(&root, "acme/config", None, "model.gguf").unwrap();
        let adopted = crate::real::instance_adopt::find_for_row(&root, id, Some(4), None).expect("saved instance matches row");
        let app = Arc::new(App::for_test(t.path()));
        let req = PlanReq {
            repo: "local/config".into(), file: None, engine: None,
            library_root: Some(root.display().to_string()), revision: None,
            smart_source_commit: None, source: None, library_id: Some(id.into()),
            download_projector: false,
        };
        let files = vec![("model.gguf".to_string(), 4u64, None)];
        let shards = snapshot_adopt_shards(&root, &sel).await.expect("shards snapshot");
        let plan = plan_adopt(&app, &req, &root, &json!({}), &files, "config".into(), "Q4".into(), &adopted, &sel, Some(4), None, &shards);
        let config = plan.get("adopt_config").expect("the approved definition config must be persisted in the adopt plan");
        assert_eq!(config["launch"]["preset"], "balanced", "the plan binds the instance launch config: {config}");
        assert_eq!(config["model"]["library_id"], id, "the plan binds the instance row identity: {config}");
    }

    async fn make_adopt_plan_for(root: &Path, repo: &str, file: &str, id: &str, app: &Arc<App>) -> Value {
        let path = root.join("models").join(id.replace('/', std::path::MAIN_SEPARATOR_STR));
        let size = std::fs::metadata(&path).unwrap().len();
        let sha = plinth_core::hash::sha256_file(&path).unwrap().0;
        let sel = crate::real::instance_adopt::resolve_selection_row(root, repo, None, file).expect("row resolves");
        let adopted = crate::real::instance_adopt::find_for_row(root, id, Some(size), Some(&sha)).expect("saved instance matches the row");
        let req = PlanReq {
            repo: repo.to_string(), file: Some(file.to_string()), engine: None,
            library_root: Some(root.display().to_string()), revision: None,
            smart_source_commit: None, source: None, library_id: Some(id.to_string()),
            download_projector: false,
        };
        let files = vec![(file.to_string(), size, Some(sha.clone()))];
        let shards = snapshot_adopt_shards(root, &sel).await.expect("all shards snapshot");
        plan_adopt(app, &req, root, &json!({}), &files, repo.into(), "Q4".into(), &adopted, &sel, Some(size), Some(&sha), &shards)
    }

    /// r4966929559: two roots with the same alias and different models, plan.library_root differs
    /// from the active library, and a library/config/row change after approval is refused with no
    /// start side effects; the active library is never changed by the refusal.
    #[tokio::test]
    async fn adopt_plan_refuses_cross_root_and_post_approval_config_or_library_changes() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let root_a = t.path().join("lib-a");
        let root_b = t.path().join("lib-b");
        let id_a = "local/alpha/main/alpha.gguf";
        let id_b = "local/other/main/other.gguf";
        let file_a = root_a.join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let file_b = root_b.join("models").join(id_b.replace('/', std::path::MAIN_SEPARATOR_STR));
        std::fs::create_dir_all(file_a.parent().unwrap()).unwrap();
        std::fs::create_dir_all(file_b.parent().unwrap()).unwrap();
        std::fs::write(&file_a, b"AAAA").unwrap();
        std::fs::write(&file_b, b"BBBB").unwrap();
        let sha_a = plinth_core::hash::sha256_file(&file_a).unwrap().0;
        let sha_b = plinth_core::hash::sha256_file(&file_b).unwrap().0;
        put_saved_instance_for_test(&root_a, "alpha", id_a, "alpha.gguf", 4, Some(&sha_a));
        put_saved_instance_for_test(&root_b, "alpha", id_b, "other.gguf", 4, Some(&sha_b));
        let app = Arc::new(App::for_test(t.path()));
        let plan_a = make_adopt_plan_for(&root_a, "local/alpha", "alpha.gguf", id_a, &app).await;
        let plan_b = make_adopt_plan_for(&root_b, "local/other", "other.gguf", id_b, &app).await;
        assert_eq!(plan_a["adopt_config"]["model"]["library_id"], id_a);
        assert_eq!(plan_b["adopt_config"]["model"]["library_id"], id_b);

        // Active B, plan explicitly for A: refused, active stays B, no host/layer/process created.
        app.settings.lock().unwrap().active_library = Some(root_b.clone());
        let err = verify_adopt_plan(&app, &PlanRec {
            id: plan_a["id"].as_str().unwrap().into(), repo: "local/alpha".into(), revision: "imported".into(),
            file_label: "alpha.gguf".into(), engine: "llama_cpp".into(), library_root: root_a.clone(), files: vec![], json: plan_a.clone(),
        }).await.expect_err("plan.library_root A must not run against active library B");
        assert_eq!(err.coded.code, Code::InstanceInvalid);
        assert_eq!(app.settings.lock().unwrap().active_library.as_deref(), Some(root_b.as_path()), "refusal must not change the active library");
        assert!(matches!(*app.slot.lock().await, crate::real::state::Slot::Empty), "refusal must not create a host/start side effect");
        assert!(app.instances.lock().unwrap().is_none(), "refusal must not build an instance layer");

        // Active A: the plan verifies; changing its launch config or row content after approval refuses.
        app.settings.lock().unwrap().active_library = Some(root_a.clone());
        let plan_rec_a = PlanRec {
            id: plan_a["id"].as_str().unwrap().into(), repo: "local/alpha".into(), revision: "imported".into(),
            file_label: "alpha.gguf".into(), engine: "llama_cpp".into(), library_root: root_a.clone(), files: vec![], json: plan_a.clone(),
        };
        let (matched, shards) = verify_adopt_plan(&app, &plan_rec_a).await.expect("active A matches plan.library_root A");
        assert_eq!((matched.library_id.as_str(), matched.library_root.as_path()), (id_a, root_a.as_path()));
        assert_eq!(matched.config, plan_a["adopt_config"]);
        assert!(!shards.is_empty());
        let inst_file = root_a.join("instances/alpha.json");
        let original = std::fs::read_to_string(&inst_file).unwrap();
        let mut changed: Value = serde_json::from_str(&original).unwrap();
        changed["launch"]["preset"] = json!("long_context");
        std::fs::write(&inst_file, serde_json::to_vec_pretty(&changed).unwrap()).unwrap();
        assert!(verify_adopt_plan(&app, &plan_rec_a).await.is_err(), "changed launch config after approval must refuse");
        assert_eq!(app.settings.lock().unwrap().active_library.as_deref(), Some(root_a.as_path()));
        std::fs::write(&inst_file, &original).unwrap();
        verify_adopt_plan(&app, &plan_rec_a).await.expect("restored config verifies");
        std::fs::write(&file_a, b"ZZZZ").unwrap();
        assert!(verify_adopt_plan(&app, &plan_rec_a).await.is_err(), "same-length replaced row must refuse");
        std::fs::write(&file_a, b"AAAA").unwrap();
        verify_adopt_plan(&app, &plan_rec_a).await.expect("restored row verifies");

        // Library switched after approval (A -> B): refused, active stays B.
        app.settings.lock().unwrap().active_library = Some(root_b.clone());
        assert!(verify_adopt_plan(&app, &plan_rec_a).await.is_err(), "post-approval library switch must refuse the A plan");
        assert_eq!(app.settings.lock().unwrap().active_library.as_deref(), Some(root_b.as_path()));
        let plan_rec_b = PlanRec {
            id: plan_b["id"].as_str().unwrap().into(), repo: "local/other".into(), revision: "imported".into(),
            file_label: "other.gguf".into(), engine: "llama_cpp".into(), library_root: root_b.clone(), files: vec![], json: plan_b.clone(),
        };
        let (matched_b, _) = verify_adopt_plan(&app, &plan_rec_b).await.expect("active B matches plan.library_root B");
        assert_eq!(matched_b.library_id, id_b, "same alias in the active root uses B's approved model only");
    }

    struct RealChildLauncher {
        lib: plinth_engines::Library,
    }

    impl plinth_engines::instances::InstanceLauncher for RealChildLauncher {
        fn prepare<'a>(&'a self, definition: &'a plinth_engines::instances::Instance) -> plinth_engines::instances::LaunchFut<'a, Result<plinth_engines::instances::InstanceLaunch, plinth_engines::manage::ManageError>> {
            let alias = definition.alias.clone();
            let lib = self.lib.clone();
            let lib_root = lib.root().to_path_buf();
            let model_path = lib_root.join("models").join(definition.model.library_id.replace('/', std::path::MAIN_SEPARATOR_STR));
            let size = definition.model.size_bytes;
            Box::pin(async move {
                if !model_path.is_file() {
                    return Err(plinth_engines::manage::ManageError::new(404, Code::ModelFilesMissing, format!("the model file is gone: {}", model_path.display())));
                }
                let helper = plinth_engines::contract::fake::helper_executable();
                assert!(helper.is_file(), "run the fake helper build first (looked for {})", helper.display());
                let engine = plinth_engines::contract::fake::FakeEngine::with_config(
                    helper,
                    plinth_engines::contract::fake::FakeConfig { graceful_stop: false, chat_text: format!("answer from {alias}"), ..Default::default() },
                );
                let build = engine.manifest().resolve(&lib_root).map_err(|e| plinth_engines::manage::ManageError::new(500, Code::Internal, e.to_string()))?;
                let prepared = plinth_engines::contract::Prepared {
                    build,
                    model: plinth_engines::contract::ModelRef {
                        name: "contract-model".into(),
                        format: plinth_engines::contract::ModelFormat::Gguf,
                        files: vec![model_path.clone()],
                        companions: Vec::new(),
                        total_bytes: size,
                    },
                    options: plinth_engines::types::LaunchOptions {
                        alias: Some(alias.clone()),
                        mmproj: plinth_engines::modelmeta::vision_choice(&lib, &definition.model.library_id)?,
                        context: Some(512),
                        tuning: plinth_engines::types::Tuning { devices: Some(plinth_engines::hardware::Devices::Cpu), ..Default::default() },
                        ..Default::default()
                    },
                    artifacts: std::collections::BTreeMap::new(),
                    fingerprint: "0".repeat(64),
                };
                let locks = plinth_engines::mtp::lock_paths(&[model_path]).map_err(|e| plinth_engines::manage::ManageError::new(500, Code::Internal, e.to_string()))?;
                Ok(plinth_engines::instances::InstanceLaunch {
                    engine: Arc::new(engine) as Arc<dyn plinth_engines::contract::Engine>,
                    prepared,
                    preset: plinth_engines::types::Preset { id: PresetId::Balanced, label: "Balanced".into(), summary: String::new() },
                    hw: HardwareFacts { gpus: Vec::new(), ram_total_bytes: 16 << 30, ram_free_bytes: Some(8 << 30) },
                    locks,
                    ready_timeout: Some(Duration::from_secs(20)),
                    poll_interval: Some(Duration::from_millis(25)),
                    content: None,
                })
            })
        }
    }

    async fn desktop_start_rig(t: &tempfile::TempDir) -> (Arc<App>, plinth_engines::Library, Arc<crate::real::instances::Instances>, Arc<plinth_engines::host::EngineHost>, String, String) {
        let lib = plinth_engines::Library::new(t.path().join("lib"));
        // The gateway carries the test process's local proof so the real chat attachment path
        // can exercise signed loopback requests without touching the user's credential store.
        let id_a = "local/alpha/main/alpha.gguf";
        let id_b = "local/beta/main/beta.gguf";
        for (id, bytes) in [(id_a, &b"GGUF-ALPHA"[..]), (id_b, &b"GGUF-BETA!"[..])] {
            let p = lib.root().join("models").join(id.replace('/', std::path::MAIN_SEPARATOR_STR));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, bytes).unwrap();
            let sha = plinth_core::hash::sha256_file(&p).unwrap().0;
            let alias = if id == id_a { "alpha" } else { "beta" };
            let def = plinth_engines::instances::Instance::new(
                alias,
                None,
                plinth_engines::instances::EngineRef::new(plinth_engines::types::EngineId::LlamaCpp, "b100", plinth_engines::types::Backend::Cpu, None),
                plinth_engines::instances::ModelRef { sha256: Some(sha), library_id: id.into(), name: id.rsplit('/').next().unwrap().into(), size_bytes: bytes.len() as u64, shards: 1 },
                plinth_engines::instances::LaunchParams::default(),
            );
            plinth_engines::instances::InstanceStore::new(&lib).put(&def).unwrap();
        }
        // A fake llama.cpp b100 CPU build record in this test library so run_info_for_instance resolves it.
        let build_dir = lib.root().join("engines/llama_cpp/b100-cpu");
        std::fs::create_dir_all(&build_dir).unwrap();
        std::fs::write(build_dir.join("llama-server.exe"), b"fake").unwrap();
        std::fs::write(build_dir.join("engine.json"), serde_json::to_vec(&json!({
            "engine": "llama_cpp", "version": "b100", "backend": "cpu", "commit": null, "mode": "downloaded",
            "external_dir": null, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })).unwrap()).unwrap();
        let data = t.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let inst = Arc::new(crate::real::instances::Instances::build(&lib, None, Arc::new(RealChildLauncher { lib: lib.clone() }), &data, true).unwrap());
        let gw = plinth_engines::gateway::Gateway::start(plinth_engines::gateway::GatewayConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            local_token: crate::real::hub::local_token(),
            ..Default::default()
        }).await.unwrap();
        let host = Arc::new(plinth_engines::host::EngineHost::new(lib.clone(), gw));
        host.set_adopted_registry(Some(inst.registry.clone()));
        let app = Arc::new(App::for_test(t.path()));
        app.settings.lock().unwrap().active_library = Some(lib.root().to_path_buf());
        *app.slot.lock().await = crate::real::state::Slot::Host(host.clone());
        *app.instances.lock().unwrap() = Some(inst.clone());
        (app, lib, inst, host, id_a.into(), id_b.into())
    }

    /// The direct adopted page and host publication carry the exact explicit projector the
    /// prepared launch used, even when automatic pairing could not find that file beside the model.
    #[tokio::test(flavor = "multi_thread")]
    async fn adopted_start_publishes_the_effective_explicit_projector() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, _inst, host, id_a, _id_b) = desktop_start_rig(&t).await;
        let projector = lib.root().join("models/local/vision/main/explicit.gguf");
        std::fs::create_dir_all(projector.parent().unwrap()).unwrap();
        std::fs::write(&projector, arch_gguf_bytes("clip", "explicit adopted projector")).unwrap();
        let store = plinth_engines::modelmeta::ModelStore::new(&lib);
        store.set_mmproj(&id_a, plinth_engines::modelmeta::MmprojSetting::File { file: "local/vision/main/explicit.gguf".into() }).unwrap();
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts with its prepared projector");

        let page = app.instance.lock().unwrap().clone();
        assert_eq!(page.mmproj, Some(plinth_engines::MmprojChoice::File(projector.clone())), "the adopted page records the prepared explicit choice");
        assert_eq!(host.running().unwrap().options.mmproj, Some(plinth_engines::MmprojChoice::File(projector.clone())), "the host publication carries the same choice");
        let vision = crate::real::chat::vision_state(app.clone(), &page).await.expect("adopted explicit projector vision state");
        assert_eq!(vision.projector.as_deref(), Some(projector.as_path()));
        assert!(plinth_engines::attachments::accepts_images(&vision), "chat images remain enabled for the actual adopted launch: {vision:?}");
        *app.gateway_addr.lock().unwrap() = host.gateway.addr().to_string();
        let facts = crate::real::chat::run_facts(&app, &page).await;
        assert!(facts.images, "the live adopted gateway accepts image attachments: {:?} {:?}", facts.state, facts.run);

        // Send a real data-URL attachment through the adopted loopback chat. A monitor takeover
        // reads the same host RunInfo checked above, so it cannot repair the page to automatic/Off.
        use tauri::Listener;
        let handle = tauri::Builder::default().any_thread().manage(app.clone())
            .build(tauri::generate_context!()).expect("isolated Tauri handle").handle().clone();
        let events = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let events2 = events.clone();
        handle.listen("chat://delta", move |event| {
            events2.lock().unwrap().push(serde_json::from_str(event.payload()).unwrap());
        });
        let messages = || vec![json!({
            "role": "user", "content": "inspect this pixel",
            "attachments": [{"kind": "image", "name": "pixel.png", "size": 1, "mime": "image/png", "url": "data:image/png;base64,iVBORw0KGgo="}]
        })];
        crate::real::chat::run_chat(app.clone(), handle.clone(), "adopted-image".into(), messages(), None).await;
        let sent = events.lock().unwrap().clone();
        let done = sent.iter().rev().find(|e| e["id"] == "adopted-image" && e["done"] == true).expect("image chat completes");
        let chat_logs = app.logs.lock().unwrap().iter().map(|l| format!("{} {}: {}", l.level, l.source, l.text)).collect::<Vec<_>>();
        assert!(done.get("error").is_none(), "the actual image attachment was accepted, not refused: {sent:?}; logs={chat_logs:?}");

        {
            let _gate = app.switch_gate.lock().await;
            crate::real::engine::stop_instance_locked_inner(&app, None).await.expect("alpha stops after the image check");
        }

        // Explicit Off is equally part of the launch truth: the next adopted start publishes Off
        // and the same real attachment is refused before any engine request is made.
        store.set_mmproj(&id_a, plinth_engines::modelmeta::MmprojSetting::Off).unwrap();
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha restarts with explicit Off");
        let off_page = app.instance.lock().unwrap().clone();
        assert_eq!(off_page.mmproj, Some(plinth_engines::MmprojChoice::Off));
        assert_eq!(host.running().unwrap().options.mmproj, Some(plinth_engines::MmprojChoice::Off));
        assert!(!crate::real::chat::run_facts(&app, &off_page).await.images, "Off disables image attachments for this exact run");
        crate::real::chat::run_chat(app.clone(), handle, "adopted-image-off".into(), messages(), None).await;
        let refused = events.lock().unwrap().clone();
        let off_done = refused.iter().rev().find(|e| e["id"] == "adopted-image-off" && e["done"] == true).expect("Off refusal completes");
        assert!(off_done.get("error").is_some(), "explicit Off really refuses the image attachment: {refused:?}");

        let _gate = app.switch_gate.lock().await;
        crate::real::engine::stop_instance_locked_inner(&app, None).await.expect("Off alpha stops after the check");
    }

    /// A prepared automatic mmproj=None is part of the launch snapshot too. Changing the saved
    /// setting to Off after the runner starts must not rewrite that live launch to Off.
    #[tokio::test(flavor = "multi_thread")]
    async fn adopted_automatic_projector_is_not_replaced_by_a_later_saved_off() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, _inst, host, id_a, _id_b) = desktop_start_rig(&t).await;
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        let automatic_file = lib.root().join("models/local/alpha/main/mmproj-F16.gguf");
        std::fs::write(&automatic_file, arch_gguf_bytes("clip", "automatic file removed before publication")).unwrap();
        let store = plinth_engines::modelmeta::ModelStore::new(&lib);
        let gate = app.test_gate("adopted.after.start");
        let task = tokio::spawn({
            let (app, matched) = (app.clone(), matched_a.clone());
            async move { start_adopted_inner(&app, None, &matched, None).await }
        });
        if tokio::time::timeout(Duration::from_secs(10), gate.reached()).await.is_err() {
            let outcome = task.await;
            panic!("automatic launch did not reach publication: {outcome:?}");
        }
        store.set_mmproj(&id_a, plinth_engines::modelmeta::MmprojSetting::Off).unwrap();
        std::fs::remove_file(&automatic_file).unwrap();
        gate.open();
        tokio::time::timeout(Duration::from_secs(20), task).await.expect("automatic adopted start finishes").expect("join").expect("automatic adopted start succeeds");

        let page = app.instance.lock().unwrap().clone();
        assert_eq!(page.mmproj, None, "prepared automatic remains automatic, not the later saved Off");
        assert_eq!(host.running().unwrap().options.mmproj, None, "host and monitor RunInfo keep the prepared automatic choice even after Off and fixture removal");
        let _gate = app.switch_gate.lock().await;
        crate::real::engine::stop_instance_locked_inner(&app, None).await.expect("automatic alpha stops");
    }

    /// An already-running takeover recovers the projector from the exact runner generation, not
    /// from settings edited after that launch. A later restart records a fresh choice instead.
    #[tokio::test(flavor = "multi_thread")]
    async fn already_running_takeover_uses_the_runners_projector_snapshot() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_routing_rig(&t).await;
        let projector = lib.root().join("models/local/vision/main/explicit.gguf");
        std::fs::create_dir_all(projector.parent().unwrap()).unwrap();
        std::fs::write(&projector, arch_gguf_bytes("clip", "already-running explicit projector")).unwrap();
        let store = plinth_engines::modelmeta::ModelStore::new(&lib);
        store.set_mmproj(&id_a, plinth_engines::modelmeta::MmprojSetting::File { file: "local/vision/main/explicit.gguf".into() }).unwrap();
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        let matched_b = match_instance_for(&lib.root(), "local/beta", "beta.gguf", None, Some(&id_b)).await.expect("beta matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts with explicit projector");
        let runner_a = inst.registry.runner_handle("alpha").await.unwrap();
        let original_token = runner_a.token();
        start_adopted_inner(&app, None, &matched_b, None).await.expect("beta takes the unified publication while alpha stays routed");
        assert!(runner_a.view().is_published(), "alpha remains live beside beta");

        // This saved edit belongs to the next launch. AlreadyRunning republishes alpha without a
        // prepared-start snapshot, so it must read the original launch from the runner token.
        store.set_mmproj(&id_a, plinth_engines::modelmeta::MmprojSetting::Off).unwrap();
        let out = crate::real::cmds::instances_start_inner(&app, None, "alpha").await.expect("AlreadyRunning takes alpha back without restarting it");
        assert_eq!(out["state"], "running");
        assert_eq!(runner_a.token(), original_token, "AlreadyRunning did not restart alpha");
        assert_eq!(host.running().unwrap().options.mmproj, Some(plinth_engines::MmprojChoice::File(projector.clone())), "host retains alpha's actual projector");
        assert_eq!(app.instance.lock().unwrap().mmproj, Some(plinth_engines::MmprojChoice::File(projector.clone())), "page retains alpha's actual projector");
        assert_eq!(runner_a.view().mmproj, Some(plinth_engines::MmprojChoice::File(projector.clone())), "runner view is the snapshot authority");
        *app.gateway_addr.lock().unwrap() = host.gateway.addr().to_string();
        let running_page = app.instance.lock().unwrap().clone();
        assert!(crate::real::chat::run_facts(&app, &running_page).await.images, "the original explicit launch keeps PNG enabled even after saving Off");

        // A real new launch gets a new token and the new Off choice; no stale snapshot is reused.
        let stopped = inst.registry.stop_generation("alpha", original_token).await.unwrap();
        assert!(stopped.error.is_none(), "alpha stops before its new launch");
        store.set_mmproj(&id_a, plinth_engines::modelmeta::MmprojSetting::Off).unwrap();
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha restarts with the new Off setting");
        assert_ne!(runner_a.token(), original_token, "the restart is a new launch generation");
        assert_eq!(runner_a.view().mmproj, Some(plinth_engines::MmprojChoice::Off));
        assert_eq!(host.running().unwrap().options.mmproj, Some(plinth_engines::MmprojChoice::Off));
        assert_eq!(app.instance.lock().unwrap().mmproj, Some(plinth_engines::MmprojChoice::Off));

        // Off is itself a recorded choice: a later manual file cannot reopen images when the
        // already-running Off generation is taken over again.
        let off_token = runner_a.token();
        start_adopted_inner(&app, None, &matched_b, None).await.expect("beta takes over after Off restart");
        store.set_mmproj(&id_a, plinth_engines::modelmeta::MmprojSetting::File { file: "local/vision/main/explicit.gguf".into() }).unwrap();
        crate::real::cmds::instances_start_inner(&app, None, "alpha").await.expect("Off AlreadyRunning takes alpha back");
        assert_eq!(runner_a.token(), off_token);
        assert_eq!(host.running().unwrap().options.mmproj, Some(plinth_engines::MmprojChoice::Off));
        assert_eq!(app.instance.lock().unwrap().mmproj, Some(plinth_engines::MmprojChoice::Off));
        let off_page = app.instance.lock().unwrap().clone();
        assert!(!crate::real::chat::run_facts(&app, &off_page).await.images, "the original Off launch keeps PNG disabled even after saving a manual projector");

        let current = runner_a.token();
        let _ = inst.registry.stop_generation("alpha", current).await;
        let beta = inst.registry.runner_handle("beta").await.unwrap().token();
        let _ = inst.registry.stop_generation("beta", beta).await;
    }

    /// Prepared automatic is also stable across an AlreadyRunning takeover: the runner's None
    /// is not replaced by the next-start Off setting.
    #[tokio::test(flavor = "multi_thread")]
    async fn already_running_takeover_preserves_automatic_projector() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_routing_rig(&t).await;
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        let matched_b = match_instance_for(&lib.root(), "local/beta", "beta.gguf", None, Some(&id_b)).await.expect("beta matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts automatically");
        let token = inst.registry.runner_handle("alpha").await.unwrap().token();
        start_adopted_inner(&app, None, &matched_b, None).await.expect("beta takes over");
        let store = plinth_engines::modelmeta::ModelStore::new(&lib);
        store.set_mmproj(&id_a, plinth_engines::modelmeta::MmprojSetting::Off).unwrap();
        crate::real::cmds::instances_start_inner(&app, None, "alpha").await.expect("automatic AlreadyRunning takes alpha back");
        let runner = inst.registry.runner_handle("alpha").await.unwrap();
        assert_eq!(runner.token(), token);
        assert_eq!(runner.view().mmproj, None);
        assert_eq!(host.running().unwrap().options.mmproj, None);
        assert_eq!(app.instance.lock().unwrap().mmproj, None);
        let _ = inst.registry.stop_generation("alpha", token).await;
        let beta = inst.registry.runner_handle("beta").await.unwrap().token();
        let _ = inst.registry.stop_generation("beta", beta).await;
    }

    /// A successful update restart follows the new active build in memory only; the original
    /// pinned definition is untouched, and a later ordinary start uses that pin again.
    #[tokio::test(flavor = "multi_thread")]
    async fn update_restart_follows_active_without_rewriting_the_pinned_definition() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, _id_b) = desktop_start_rig(&t).await;
        let build_dir = lib.root().join("engines/llama_cpp/b101-cpu");
        std::fs::create_dir_all(&build_dir).unwrap();
        std::fs::write(build_dir.join("llama-server.exe"), b"fake-new").unwrap();
        std::fs::write(build_dir.join("engine.json"), serde_json::to_vec(&json!({
            "engine": "llama_cpp", "version": "b101", "backend": "cpu", "commit": null, "mode": "downloaded",
            "external_dir": null, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })).unwrap()).unwrap();
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts pinned");
        let token = inst.registry.runner_handle("alpha").await.unwrap().token();
        let stopped = inst.registry.stop_generation("alpha", token).await.unwrap();
        assert!(stopped.error.is_none());

        start_adopted_inner_with_follow_active(&app, None, &matched_a, None, true).await.expect("update restart follows active");
        assert_eq!(host.running().unwrap().build.version, "b101", "the update restart uses the new active build");
        assert!(!inst.store.get("alpha").unwrap().engine.follow_active, "the persisted pin is not rewritten");
        let token = inst.registry.runner_handle("alpha").await.unwrap().token();
        let stopped = inst.registry.stop_generation("alpha", token).await.unwrap();
        assert!(stopped.error.is_none());

        start_adopted_inner(&app, None, &matched_a, None).await.expect("ordinary start uses the original pin");
        assert_eq!(host.running().unwrap().build.version, "b100");
        let token = inst.registry.runner_handle("alpha").await.unwrap().token();
        let _ = inst.registry.stop_generation("alpha", token).await;
    }

    /// An update restart must not stop a successor that won the host after the update returned.
    #[tokio::test(flavor = "multi_thread")]
    async fn update_restart_refuses_to_replace_a_new_successor() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, _id_b) = desktop_start_rig(&t).await;
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts as the successor");
        let runner = inst.registry.runner_handle("alpha").await.unwrap();
        let token = runner.token();
        let err = start_adopted_inner_for_update(&app, None, &matched_a, None, true, true, None).await.expect_err("a new successor blocks the stale update restart");
        assert_eq!(err.coded.code, Code::SwitchBusy);
        assert_eq!(host.running().unwrap().alias, "alpha", "the successor stays published");
        assert!(plinth_engines::job::process_alive(runner.view().pid.unwrap()), "the successor was not stopped");
        assert_eq!(runner.token(), token);
        let _ = inst.registry.stop_generation("alpha", token).await;
    }

    /// r4966929547: the Studio direct adopted start (`start_adopted`, shared by Prepare's adopt plan)
    /// handles a CleanupStuck stop: ownership/route/process/port/lock/page stay on alpha, beta does not
    /// start, and after the exact old runner releases, the retry switches to beta normally.
    #[tokio::test(flavor = "multi_thread")]
    async fn start_adopted_cleanup_stuck_keeps_ownership_and_route_then_retries() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_start_rig(&t).await;
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        let matched_b = match_instance_for(&lib.root(), "local/beta", "beta.gguf", None, Some(&id_b)).await.expect("beta matches");
        let runner_a = inst.registry.runner_handle("alpha").await.unwrap();
        runner_a.fail_next_job_query_for_tests(Duration::from_secs(8));
        runner_a.set_stop_confirm_margin_for_tests(Duration::from_millis(250));
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts adopted with no window");
        let ad1 = host.adopted_run().expect("alpha adopted");
        let alpha_view = runner_a.view();
        let alpha_port = alpha_view.port.expect("alpha port");
        let alpha_pid = alpha_view.pid.expect("alpha pid");
        let alpha_token = engine::adopted_page_token(&ad1);
        assert_eq!(host.gateway.backend().map(|b| b.port), Some(alpha_port));
        let alpha_model = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        assert!(plinth_engines::mtp::maintenance_lock(&alpha_model).is_err(), "alpha holds its model lock");
        {
            let page = app.instance.lock().unwrap();
            assert_eq!((page.state, page.alias.as_str(), page.instance_id.as_str()), ("running", "alpha", alpha_token.as_str()));
        }

        // beta direct start must retry the adopted stop; CleanupStuck keeps alpha's ownership and route.
        let err = start_adopted_inner(&app, None, &matched_b, None).await.expect_err("CleanupStuck refuses the successor");
        assert_eq!(err.coded.code, Code::StopFailed, "{}", err.english());
        assert_eq!(host.adopted_run().map(|a| a.generation), Some(ad1.generation), "adoption generation unchanged");
        assert_eq!(host.running().unwrap().instance, engine::adopted_page_token(&ad1), "host instance identity unchanged");
        assert_eq!(host.gateway.backend().map(|b| b.port), Some(alpha_port), "gateway route still alpha");
        // job::process_alive conservatively reports true on every non-Windows host.
        assert!(rv_accept_pid_alive(alpha_pid), "alpha child preserved");
        assert!(std::net::TcpListener::bind(("127.0.0.1", alpha_port)).is_err(), "alpha port preserved");
        assert!(plinth_engines::mtp::maintenance_lock(&alpha_model).is_err(), "alpha model lock preserved");
        assert_eq!(runner_a.view().state, plinth_engines::runner::RunnerState::Stopping);
        let beta_view = inst.registry.get("beta").await.unwrap();
        assert_eq!(beta_view.view.state, plinth_engines::runner::RunnerState::Stopped, "no beta process started");
        assert!(!beta_view.view.is_published());
        {
            let page = app.instance.lock().unwrap();
            assert_eq!((page.state, page.alias.as_str(), page.instance_id.as_str()), ("running", "alpha", alpha_token.as_str()), "page keeps its truthful current ownership");
        }

        // Let alpha exit and the watcher finish cleanup once the fault window expires.
        let c = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(3)).build().unwrap();
        let _ = c.post(format!("http://127.0.0.1:{alpha_port}/shutdown")).send().await;
        let deadline = std::time::Instant::now() + Duration::from_secs(25);
        loop {
            if !rv_accept_pid_alive(alpha_pid)
                && runner_a.view().state == plinth_engines::runner::RunnerState::Stopped
                && std::net::TcpListener::bind(("127.0.0.1", alpha_port)).is_ok()
                && plinth_engines::mtp::maintenance_lock(&alpha_model).is_ok()
                && host.adopted_run().is_none() && host.running().is_none() && host.gateway.backend().is_none()
            {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "old cleanup did not finish");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // Retry: now the exact old runner is gone and beta starts normally.
        start_adopted_inner(&app, None, &matched_b, None).await.expect("beta starts after cleanup release");
        let ad_b = host.adopted_run().expect("beta adopted");
        let beta_view = inst.registry.get("beta").await.unwrap();
        let beta_pid = beta_view.view.pid.expect("beta pid");
        assert_eq!(host.running().unwrap().alias, "beta");
        assert!(rv_accept_pid_alive(beta_pid));
        assert_eq!(host.gateway.backend().map(|b| b.port), beta_view.view.port);
        assert_eq!(app.instance.lock().unwrap().instance_id, engine::adopted_page_token(&ad_b));
        {
            let _gate = app.switch_gate.lock().await;
            engine::stop_instance_locked_inner(&app, None).await.expect("beta stops cleanly");
        }
        let beta_model = lib.root().join("models").join(id_b.replace('/', std::path::MAIN_SEPARATOR_STR));
        assert!(plinth_engines::mtp::maintenance_lock(&beta_model).is_ok(), "beta releases its model lock");
    }

    /// A stale adopted publication for an older generation of an alias must not stop or hurt a
    /// newer same-alias runner: the shared pre-start ownership check clears only the stale host
    /// publication and leaves the new process running, published and locked.
    #[tokio::test(flavor = "multi_thread")]
    async fn direct_start_ownership_check_does_not_hurt_a_newer_same_alias_process() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, _id_b) = desktop_start_rig(&t).await;
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts");
        let runner_a = inst.registry.runner_handle("alpha").await.unwrap();
        let current = runner_a.token();
        let view = runner_a.view();
        let pid = view.pid.unwrap();
        let port = view.port.unwrap();
        // Overwrite the host publication with a stale adoption identity (as if an old generation had
        // somehow been published) while the registry's current runner is the new same-alias process.
        let stale = plinth_engines::host::RunInfo {
            engine: plinth_engines::types::EngineId::LlamaCpp,
            build: plinth_engines::types::BuildRef { engine: plinth_engines::types::EngineId::LlamaCpp, version: "old".into(), backend: plinth_engines::types::Backend::Cpu },
            commit: None, model_name: "alpha".into(), model_path: PathBuf::from("model.gguf"), model_library_id: None, options: plinth_engines::types::LaunchOptions::default(),
            preset: PresetId::Balanced, hardware: HardwareFacts::default(), origin: plinth_engines::host::LoadOrigin::Manual,
            port: 1, alias: "alpha".into(), instance: "old".into(), ready_ms: 0, generation: 0,
        };
        host.adopt_run(stale);
        let outcome = engine::stop_current_adopted_for_start(&app, None, "beta", false).await.expect("stale token handled without stopping the new runner");
        assert_eq!(outcome, engine::StartStopOutcome::Stopped);
        assert!(host.adopted_run().is_none(), "stale host publication cleared");
        assert_eq!(runner_a.token(), current);
        assert_eq!(runner_a.view().state, plinth_engines::runner::RunnerState::Running, "new same-alias runner stays running");
        assert!(runner_a.view().is_published());
        assert!(plinth_engines::job::process_alive(pid), "new same-alias process stays alive");
        assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_err(), "new same-alias port stays bound");
        let alpha_model = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        assert!(plinth_engines::mtp::maintenance_lock(&alpha_model).is_err(), "new same-alias model lock stays held");
        // Cleanup only the fixture's own new runner.
        let _ = inst.registry.stop_generation("alpha", current).await;
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while plinth_engines::job::process_alive(pid) || plinth_engines::mtp::maintenance_lock(&alpha_model).is_err() {
            assert!(std::time::Instant::now() < deadline, "fixture cleanup did not finish");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// A launcher that records which definition it was asked to prepare and refuses before any
    /// child exists, so a misbound start is visible without leaking a process in a red run.
    struct RecordingLauncher {
        attempts: Arc<Mutex<Vec<String>>>,
    }

    impl plinth_engines::instances::InstanceLauncher for RecordingLauncher {
        fn prepare<'a>(
            &'a self,
            definition: &'a plinth_engines::instances::Instance,
        ) -> plinth_engines::instances::LaunchFut<'a, Result<plinth_engines::instances::InstanceLaunch, plinth_engines::manage::ManageError>> {
            let id = definition.model.library_id.clone();
            let attempts = self.attempts.clone();
            Box::pin(async move {
                attempts.lock().unwrap().push(id);
                Err(plinth_engines::manage::ManageError::new(404, Code::ModelFilesMissing, "recording launcher: nothing may be started for the wrong library"))
            })
        }
    }

    /// Codex r4968207066: with no engine host yet and two libraries holding the same alias,
    /// switching settings from A to B during the async shard verification must safely refuse
    /// before acquiring/starting B's definition (and must never launch A's approval against B).
    #[tokio::test(flavor = "multi_thread")]
    async fn start_adopted_refuses_library_switch_during_shard_verification() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let root_a = t.path().join("lib-a");
        let root_b = t.path().join("lib-b");
        let id_a = "local/alpha/main/alpha.gguf";
        let id_b = "local/beta/main/beta.gguf";
        let file_a = root_a.join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let file_b = root_b.join("models").join(id_b.replace('/', std::path::MAIN_SEPARATOR_STR));
        std::fs::create_dir_all(file_a.parent().unwrap()).unwrap();
        std::fs::create_dir_all(file_b.parent().unwrap()).unwrap();
        std::fs::write(&file_a, b"AAAA").unwrap();
        std::fs::write(&file_b, b"BBBB").unwrap();
        let sha_a = plinth_core::hash::sha256_file(&file_a).unwrap().0;
        let sha_b = plinth_core::hash::sha256_file(&file_b).unwrap().0;
        put_saved_instance_for_test(&root_a, "alpha", id_a, "alpha.gguf", 4, Some(&sha_a));
        put_saved_instance_for_test(&root_b, "alpha", id_b, "beta.gguf", 4, Some(&sha_b));

        let data = t.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let attempts = Arc::new(Mutex::new(Vec::<String>::new()));
        let layer_b = Arc::new(
            crate::real::instances::Instances::build(
                &plinth_engines::Library::new(&root_b),
                None,
                Arc::new(RecordingLauncher { attempts: attempts.clone() }),
                &data,
                true,
            )
            .expect("layer B builds without a gateway"),
        );
        let app = Arc::new(App::for_test(t.path()));
        app.settings.lock().unwrap().active_library = Some(root_a.clone());
        // No engine host exists yet; the only built layer in memory belongs to B (the exact
        // acquisition a stale active-root lookup would pick once settings move to B).
        *app.instances.lock().unwrap() = Some(layer_b.clone());
        assert!(matches!(*app.slot.lock().await, crate::real::state::Slot::Empty), "no host is built before the start");

        let matched_a = match_instance_for(&root_a, "local/alpha", "alpha.gguf", None, Some(id_a)).await.expect("alpha A matches");
        let sel = crate::real::instance_adopt::resolve_selection_row(&root_a, "local/alpha", None, "alpha.gguf").unwrap();
        let shards = snapshot_adopt_shards(&root_a, &sel).await.expect("shards snapshot");
        let gate = app.test_gate("adopted.shards");
        let task = tokio::spawn({
            let (app, matched, shards) = (app.clone(), matched_a.clone(), shards.clone());
            async move { start_adopted_inner(&app, None, &matched, Some(&shards)).await }
        });
        gate.reached().await;
        crate::real::settings::set(&app, json!({ "library_root": root_b.to_string_lossy() }))
            .await
            .expect("settings switch A to B succeeds");
        assert_eq!(app.settings.lock().unwrap().active_library.as_deref(), Some(root_b.as_path()));
        gate.open();
        let err = tokio::time::timeout(Duration::from_secs(15), task)
            .await
            .expect("start_adopted must not deadlock")
            .expect("join")
            .expect_err("an active library change during shard verification must be refused");
        assert_eq!(err.coded.code, Code::InstanceInvalid, "{}", err.english());
        assert!(attempts.lock().unwrap().is_empty(), "the B definition of the same alias must never be prepared or started: {:?}", attempts.lock().unwrap());
        assert!(!layer_b.registry.get("alpha").await.unwrap().view.is_published(), "B's alpha must not start");
        assert!(matches!(*app.slot.lock().await, crate::real::state::Slot::Empty), "the refusal creates no host for the wrong library");
        assert_eq!(app.settings.lock().unwrap().active_library.as_deref(), Some(root_b.as_path()), "the refusal leaves the chosen active library untouched");
        let _ = sha_b;
        let _ = id_b;
    }
    /// Devin 0002: `instances_start` for a successor whose model file is gone must refuse
    /// before stopping the adopted alpha. Alpha keeps its process, port, model lock, adoption,
    /// gateway route and page state; beta never starts.
    #[tokio::test(flavor = "multi_thread")]
    async fn instances_start_missing_successor_keeps_adopted_alpha_online() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_start_rig(&t).await;
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts adopted");
        let ad1 = host.adopted_run().expect("alpha adopted");
        let runner_a = inst.registry.runner_handle("alpha").await.unwrap();
        let alpha_port = runner_a.view().port.expect("alpha port");
        let alpha_pid = runner_a.view().pid.expect("alpha pid");
        let alpha_token = engine::adopted_page_token(&ad1);
        let alpha_model = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let queue = inst.registry.queue_handle("alpha").await.expect("alpha queue");
        assert_eq!(host.gateway.backend().map(|b| b.port), Some(alpha_port));
        assert!(queue.wall().is_none(), "alpha queue is open before the failed start");

        let beta_model = lib.root().join("models").join(id_b.replace('/', std::path::MAIN_SEPARATOR_STR));
        std::fs::remove_file(&beta_model).unwrap();
        let err = crate::real::cmds::instances_start_inner(&app, None, "beta").await.expect_err("missing beta model must refuse the start");
        assert_eq!(err.coded.code, Code::ModelFilesMissing, "{}", err.english());

        assert!(plinth_engines::job::process_alive(alpha_pid), "alpha child stays alive on failed successor validation");
        assert!(std::net::TcpListener::bind(("127.0.0.1", alpha_port)).is_err(), "alpha port stays bound");
        assert!(plinth_engines::mtp::maintenance_lock(&alpha_model).is_err(), "alpha model lock stays held");
        assert_eq!(host.adopted_run().map(|a| a.generation), Some(ad1.generation), "adoption ownership unchanged");
        assert_eq!(host.running().unwrap().instance, alpha_token, "host running identity unchanged");
        assert_eq!(host.gateway.backend().map(|b| b.port), Some(alpha_port), "gateway backend stays on alpha");
        assert_eq!(runner_a.view().state, plinth_engines::runner::RunnerState::Running, "alpha runner stays Running");
        assert!(queue.wall().is_none(), "alpha queue stays open/routable");
        drop(queue.acquire().await.expect("alpha queue can still be acquired"));
        {
            let page = app.instance.lock().unwrap();
            assert_eq!((page.state, page.alias.as_str(), page.instance_id.as_str()), ("running", "alpha", alpha_token.as_str()));
        }
        let beta = inst.registry.get("beta").await.unwrap();
        assert_eq!(beta.view.state, plinth_engines::runner::RunnerState::Stopped, "no beta process started");
        assert!(!beta.view.is_published());
        let _ = beta_model;

        {
            let _gate = app.switch_gate.lock().await;
            engine::stop_instance_locked_inner(&app, None).await.expect("alpha stops cleanly");
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while plinth_engines::job::process_alive(alpha_pid) || plinth_engines::mtp::maintenance_lock(&alpha_model).is_err() {
            assert!(std::time::Instant::now() < deadline, "cleanup did not finish");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// Codex r4968207048 desktop side: a direct adopted start (Studio/Prepare) must wait for the
    /// host's operation lock while another switch owns it, then replace the old model exactly.
    /// No alpha2/port/model-lock orphan, and no lock-order deadlock.
    #[tokio::test(flavor = "multi_thread")]
    async fn start_adopted_waits_for_host_operation_and_has_no_orphan() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_start_rig(&t).await;
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        let matched_b = match_instance_for(&lib.root(), "local/beta", "beta.gguf", None, Some(&id_b)).await.expect("beta matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts adopted");
        let runner_a = inst.registry.runner_handle("alpha").await.unwrap();
        let alpha_port = runner_a.view().port.unwrap();
        let alpha_pid = runner_a.view().pid.unwrap();
        let alpha_model = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));

        let (locked_tx, locked_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let holder_host = host.clone();
        let holder = tokio::spawn(async move {
            let _op = holder_host.operation().await;
            let _ = locked_tx.send(());
            let _ = release_rx.await;
        });
        locked_rx.await.expect("holder acquired the host operation");
        let gate = app.test_gate("adopted.before.operation");
        let mut beta_task = tokio::spawn({
            let (app, matched_b) = (app.clone(), matched_b.clone());
            async move { start_adopted_inner(&app, None, &matched_b, None).await }
        });
        gate.reached().await;
        gate.open();
        let early = tokio::time::timeout(Duration::from_millis(400), &mut beta_task).await;
        assert!(early.is_err(), "the start must wait while the host operation lock is held");
        assert!(plinth_engines::job::process_alive(alpha_pid), "alpha stays alive while the start waits");
        assert_eq!(host.running().unwrap().alias, "alpha", "alpha remains the published owner while waiting");
        assert_eq!(inst.registry.get("beta").await.unwrap().view.state, plinth_engines::runner::RunnerState::Stopped, "beta has not started while waiting");
        release_tx.send(()).unwrap();
        holder.await.expect("holder task joins");
        let beta_result = tokio::time::timeout(Duration::from_secs(25), beta_task)
            .await
            .expect("start must not deadlock after the operation releases")
            .expect("join");
        beta_result.expect("beta starts after the host operation releases");
        let beta = inst.registry.get("beta").await.unwrap();
        let beta_port = beta.view.port.expect("beta port");
        let beta_pid = beta.view.pid.expect("beta pid");
        let beta_model = lib.root().join("models").join(id_b.replace('/', std::path::MAIN_SEPARATOR_STR));
        assert!(!plinth_engines::job::process_alive(alpha_pid), "alpha was stopped by the serialized start");
        assert!(std::net::TcpListener::bind(("127.0.0.1", alpha_port)).is_ok(), "alpha port released");
        assert!(plinth_engines::mtp::maintenance_lock(&alpha_model).is_ok(), "alpha model lock released");
        assert!(host.gateway.backend().map(|b| b.port) == Some(beta_port), "gateway route is beta");
        assert_eq!(host.running().unwrap().alias, "beta");
        {
            let _gate = app.switch_gate.lock().await;
            engine::stop_instance_locked_inner(&app, None).await.expect("beta stops cleanly");
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while plinth_engines::job::process_alive(beta_pid) || plinth_engines::mtp::maintenance_lock(&beta_model).is_err() {
            assert!(std::time::Instant::now() < deadline, "beta cleanup did not finish");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    async fn desktop_routing_rig(t: &tempfile::TempDir) -> (Arc<App>, plinth_engines::Library, Arc<crate::real::instances::Instances>, Arc<plinth_engines::host::EngineHost>, String, String) {
        let lib = plinth_engines::Library::new(t.path().join("lib"));
        let id_a = "local/alpha/main/alpha.gguf";
        let id_b = "local/beta/main/beta.gguf";
        for (id, bytes) in [(id_a, &b"GGUF-ALPHA"[..]), (id_b, &b"GGUF-BETA!"[..])] {
            let p = lib.root().join("models").join(id.replace('/', std::path::MAIN_SEPARATOR_STR));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, bytes).unwrap();
            let sha = plinth_core::hash::sha256_file(&p).unwrap().0;
            let alias = if id == id_a { "alpha" } else { "beta" };
            let def = plinth_engines::instances::Instance::new(
                alias,
                None,
                plinth_engines::instances::EngineRef::new(plinth_engines::types::EngineId::LlamaCpp, "b100", plinth_engines::types::Backend::Cpu, None),
                plinth_engines::instances::ModelRef { sha256: Some(sha), library_id: id.into(), name: id.rsplit('/').next().unwrap().into(), size_bytes: bytes.len() as u64, shards: 1 },
                plinth_engines::instances::LaunchParams::default(),
            );
            plinth_engines::instances::InstanceStore::new(&lib).put(&def).unwrap();
        }
        let build_dir = lib.root().join("engines/llama_cpp/b100-cpu");
        std::fs::create_dir_all(&build_dir).unwrap();
        std::fs::write(build_dir.join("llama-server.exe"), b"fake").unwrap();
        std::fs::write(build_dir.join("engine.json"), serde_json::to_vec(&json!({
            "engine": "llama_cpp", "version": "b100", "backend": "cpu", "commit": null, "mode": "downloaded",
            "external_dir": null, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })).unwrap()).unwrap();
        let data = t.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let gw = plinth_engines::gateway::Gateway::start(plinth_engines::gateway::GatewayConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            local_token: crate::real::hub::local_token(),
            ..Default::default()
        }).await.unwrap();
        let inst = Arc::new(crate::real::instances::Instances::build(&lib, Some(&gw), Arc::new(RealChildLauncher { lib: lib.clone() }), &data, true).unwrap());
        assert!(inst.routing, "the gateway is attached for multi-instance routing");
        let host = Arc::new(plinth_engines::host::EngineHost::new(lib.clone(), gw));
        host.set_adopted_registry(Some(inst.registry.clone()));
        let app = Arc::new(App::for_test(t.path()));
        app.settings.lock().unwrap().active_library = Some(lib.root().to_path_buf());
        *app.slot.lock().await = crate::real::state::Slot::Host(host.clone());
        *app.instances.lock().unwrap() = Some(inst.clone());
        (app, lib, inst, host, id_a.into(), id_b.into())
    }

    /// Devin 0001: with multi-instance routing on, starting beta must not stop the unrelated
    /// adopted alpha. Alpha's process, listener, model lock and per-alias queue/HTTP route stay
    /// usable while beta runs, and both aliases are reachable through the gateway.
    #[tokio::test(flavor = "multi_thread")]
    async fn routing_mode_start_keeps_unrelated_alpha_routed_and_listening() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, _id_b) = desktop_routing_rig(&t).await;
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts adopted");
        let runner_a = inst.registry.runner_handle("alpha").await.unwrap();
        let alpha_port = runner_a.view().port.expect("alpha port");
        let alpha_pid = runner_a.view().pid.expect("alpha pid");
        let alpha_model = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let gw_port = host.gateway.addr().port();
        let queue_a = inst.registry.queue_handle("alpha").await.expect("alpha queue");
        drop(queue_a.acquire().await.expect("alpha queue open before beta start"));

        let out = crate::real::cmds::instances_start_inner(&app, None, "beta").await.expect("beta starts in routing mode");
        assert_eq!(out["state"], "running");
        let runner_b = inst.registry.runner_handle("beta").await.unwrap();
        let beta_port = runner_b.view().port.expect("beta port");
        let beta_pid = runner_b.view().pid.expect("beta pid");
        let beta_model = lib.root().join("models").join("local/beta/main/beta.gguf".replace('/', std::path::MAIN_SEPARATOR_STR));

        assert!(plinth_engines::job::process_alive(alpha_pid), "unrelated alpha child must stay alive");
        assert!(std::net::TcpListener::bind(("127.0.0.1", alpha_port)).is_err(), "unrelated alpha port stays bound/listening");
        assert!(plinth_engines::mtp::maintenance_lock(&alpha_model).is_err(), "unrelated alpha model lock stays held");
        assert_eq!(runner_a.view().state, plinth_engines::runner::RunnerState::Running, "alpha runner stays Running");
        assert!(runner_a.view().is_published(), "alpha stays published in the registry");
        assert_eq!(runner_b.view().state, plinth_engines::runner::RunnerState::Running, "beta runner is Running");
        assert!(plinth_engines::job::process_alive(beta_pid), "beta child is alive");
        assert!(std::net::TcpListener::bind(("127.0.0.1", beta_port)).is_err(), "beta port is bound/listening");
        assert!(queue_a.wall().is_none(), "alpha queue stays open (not walled by beta start)");
        drop(queue_a.acquire().await.expect("alpha queue still acquires after beta start"));
        let queue_b = inst.registry.queue_handle("beta").await.expect("beta queue");
        drop(queue_b.acquire().await.expect("beta queue acquires"));

        let c = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(5)).build().unwrap();
        let health = c.get(format!("http://127.0.0.1:{gw_port}/i/alpha/health")).send().await.expect("gateway alpha health answers");
        assert_eq!(health.status().as_u16(), 200, "alpha health route is reachable while beta runs");
        let health_v: Value = health.json().await.unwrap();
        assert_eq!(health_v["alias"], "alpha");
        assert_eq!(health_v["state"], "running");
        assert_eq!(health_v["port"], json!(alpha_port));
        let chat = c
            .post(format!("http://127.0.0.1:{gw_port}/i/alpha/v1/chat/completions"))
            .json(&json!({"model": "alpha", "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .expect("alpha chat route answers");
        assert_eq!(chat.status().as_u16(), 200, "alpha is routed and its listener works");
        let chat_text = chat.text().await.unwrap();
        assert!(chat_text.contains("answer from alpha"), "the routed answer came from alpha: {chat_text}");
        let beta_health = c.get(format!("http://127.0.0.1:{gw_port}/i/beta/health")).send().await.expect("gateway beta health answers");
        assert_eq!(beta_health.status().as_u16(), 200);
        assert_eq!(beta_health.json::<Value>().await.unwrap()["alias"], "beta");

        let _ = betaless_cleanup(&app, &inst, &host, alpha_pid, beta_pid, &alpha_model, &beta_model).await;
    }

    async fn betaless_cleanup(
        app: &Arc<App>,
        inst: &Arc<crate::real::instances::Instances>,
        host: &Arc<plinth_engines::host::EngineHost>,
        alpha_pid: u32,
        beta_pid: u32,
        alpha_model: &Path,
        beta_model: &Path,
    ) -> Result<(), UiErr> {
        crate::real::instances::stop(inst, "alpha").await?;
        crate::real::cmds::instances_stop_inner(app, None, "beta").await?;
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while plinth_engines::job::process_alive(alpha_pid)
            || plinth_engines::job::process_alive(beta_pid)
            || plinth_engines::mtp::maintenance_lock(alpha_model).is_err()
            || plinth_engines::mtp::maintenance_lock(beta_model).is_err()
        {
            if std::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let _ = host.stop().await;
        Ok(())
    }

    /// The instances-screen command path on a CleanupStuck stop keeps alpha's ownership and
    /// returns 409 StopFailed without starting beta or leaking beta's prepared model lock; after
    /// alpha exits cleanly a retry starts beta and publishes it.
    #[tokio::test(flavor = "multi_thread")]
    async fn instances_start_cleanup_stuck_preserves_owner_then_retry_succeeds() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_start_rig(&t).await;
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        let runner_a = inst.registry.runner_handle("alpha").await.unwrap();
        runner_a.fail_next_job_query_for_tests(Duration::from_secs(4));
        runner_a.set_stop_confirm_margin_for_tests(Duration::from_millis(250));
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts adopted");
        let ad1 = host.adopted_run().expect("alpha adopted");
        let alpha_port = runner_a.view().port.expect("alpha port");
        let alpha_pid = runner_a.view().pid.expect("alpha pid");
        let alpha_token = engine::adopted_page_token(&ad1);
        let alpha_model = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let beta_model = lib.root().join("models").join(id_b.replace('/', std::path::MAIN_SEPARATOR_STR));
        let queue = inst.registry.queue_handle("alpha").await.expect("alpha queue");

        let err = crate::real::cmds::instances_start_inner(&app, None, "beta").await.expect_err("CleanupStuck must refuse beta start");
        assert_eq!(err.coded.code, Code::StopFailed, "{}", err.english());
        assert!(plinth_engines::job::process_alive(alpha_pid), "alpha child preserved");
        assert!(std::net::TcpListener::bind(("127.0.0.1", alpha_port)).is_err(), "alpha port preserved");
        assert!(plinth_engines::mtp::maintenance_lock(&alpha_model).is_err(), "alpha model lock preserved");
        assert_eq!(host.adopted_run().map(|a| a.generation), Some(ad1.generation), "adoption ownership preserved");
        assert_eq!(host.running().unwrap().instance, alpha_token, "host identity preserved");
        assert_eq!(host.gateway.backend().map(|b| b.port), Some(alpha_port), "gateway route preserved");
        assert_eq!(queue.wall(), Some(plinth_engines::instances::registry::QueueRefusal::Stopping), "alpha queue walled Stopping");
        assert_eq!(queue.acquire().await.err(), Some(plinth_engines::instances::registry::QueueRefusal::Stopping));
        assert_eq!(runner_a.view().state, plinth_engines::runner::RunnerState::Stopping);
        {
            let page = app.instance.lock().unwrap();
            assert_eq!((page.state, page.alias.as_str(), page.instance_id.as_str()), ("running", "alpha", alpha_token.as_str()));
        }
        let beta = inst.registry.get("beta").await.unwrap();
        assert_eq!(beta.view.state, plinth_engines::runner::RunnerState::Stopped, "beta did not start");
        assert!(plinth_engines::mtp::maintenance_lock(&beta_model).is_ok(), "refused beta preparation released its model lock");

        let c = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(3)).build().unwrap();
        let _ = c.post(format!("http://127.0.0.1:{alpha_port}/shutdown")).send().await;
        let deadline = std::time::Instant::now() + Duration::from_secs(25);
        loop {
            if !plinth_engines::job::process_alive(alpha_pid)
                && runner_a.view().state == plinth_engines::runner::RunnerState::Stopped
                && std::net::TcpListener::bind(("127.0.0.1", alpha_port)).is_ok()
                && plinth_engines::mtp::maintenance_lock(&alpha_model).is_ok()
                && host.adopted_run().is_none()
                && host.running().is_none()
                && host.gateway.backend().is_none()
            {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "alpha cleanup did not finish");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let out = crate::real::cmds::instances_start_inner(&app, None, "beta").await.expect("beta starts after cleanup completes");
        assert_eq!(out["state"], "running");
        let beta = inst.registry.get("beta").await.unwrap();
        let beta_pid = beta.view.pid.expect("beta pid");
        assert_eq!(host.running().unwrap().alias, "beta");
        assert_eq!(host.gateway.backend().map(|b| b.port), beta.view.port);
        {
            let _gate = app.switch_gate.lock().await;
            engine::stop_instance_locked_inner(&app, None).await.expect("beta stops cleanly");
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while plinth_engines::job::process_alive(beta_pid) || plinth_engines::mtp::maintenance_lock(&beta_model).is_err() {
            assert!(std::time::Instant::now() < deadline, "beta cleanup did not finish");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
    /// `instances_restart` validates the successor before stopping anything: a missing model on
    /// the restart target refuses without stopping the adopted alpha or taking the gateway offline.
    #[tokio::test(flavor = "multi_thread")]
    async fn instances_restart_missing_model_keeps_adopted_alpha_online() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_start_rig(&t).await;
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts adopted");
        let ad1 = host.adopted_run().expect("alpha adopted");
        let runner_a = inst.registry.runner_handle("alpha").await.unwrap();
        let alpha_port = runner_a.view().port.unwrap();
        let alpha_pid = runner_a.view().pid.unwrap();
        let alpha_model = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let beta_model = lib.root().join("models").join(id_b.replace('/', std::path::MAIN_SEPARATOR_STR));
        std::fs::remove_file(&beta_model).unwrap();
        let err = crate::real::cmds::instances_restart_inner(&app, None, "beta").await.expect_err("missing beta model must refuse the restart");
        assert_eq!(err.coded.code, Code::ModelFilesMissing, "{}", err.english());
        assert!(plinth_engines::job::process_alive(alpha_pid), "alpha stays alive");
        assert!(std::net::TcpListener::bind(("127.0.0.1", alpha_port)).is_err(), "alpha port stays bound");
        assert!(plinth_engines::mtp::maintenance_lock(&alpha_model).is_err(), "alpha model lock stays held");
        assert_eq!(host.adopted_run().map(|a| a.generation), Some(ad1.generation));
        assert_eq!(host.gateway.backend().map(|b| b.port), Some(alpha_port));
        assert_eq!(app.instance.lock().unwrap().state, "running");
        {
            let _gate = app.switch_gate.lock().await;
            engine::stop_instance_locked_inner(&app, None).await.expect("alpha stops cleanly");
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while plinth_engines::job::process_alive(alpha_pid) || plinth_engines::mtp::maintenance_lock(&alpha_model).is_err() {
            assert!(std::time::Instant::now() < deadline, "cleanup did not finish");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// In multi-instance routing mode restarting beta leaves unrelated alpha running, listening
    /// and routed; the restart still stops/replaces beta with a fresh generation and publishes it.
    #[tokio::test(flavor = "multi_thread")]
    async fn routing_mode_restart_replaces_only_target_and_keeps_alpha_routed() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, _id_b) = desktop_routing_rig(&t).await;
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts adopted");
        crate::real::cmds::instances_start_inner(&app, None, "beta").await.expect("beta starts");
        let runner_a = inst.registry.runner_handle("alpha").await.unwrap();
        let alpha_port = runner_a.view().port.unwrap();
        let alpha_pid = runner_a.view().pid.unwrap();
        let alpha_model = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let runner_b = inst.registry.runner_handle("beta").await.unwrap();
        let old_beta_gen = runner_b.view().generation;
        let old_beta_pid = runner_b.view().pid.unwrap();
        let gw_port = host.gateway.addr().port();

        let out = crate::real::cmds::instances_restart_inner(&app, None, "beta").await.expect("beta restarts");
        assert_eq!(out["state"], "running", "{out}");
        assert_eq!(out["stop"]["state"], "stopped", "{out}");
        assert_eq!(out["start"]["state"], "running", "{out}");
        let runner_b_after = inst.registry.runner_handle("beta").await.unwrap();
        assert!(runner_b_after.view().generation > old_beta_gen, "restart created a fresh beta generation");
        let new_beta_pid = runner_b_after.view().pid.unwrap();
        assert!(!plinth_engines::job::process_alive(old_beta_pid) || old_beta_pid == new_beta_pid, "old beta runner stopped");
        assert!(plinth_engines::job::process_alive(alpha_pid), "unrelated alpha stays alive through beta's restart");
        assert!(std::net::TcpListener::bind(("127.0.0.1", alpha_port)).is_err(), "alpha port stays bound");
        assert!(plinth_engines::mtp::maintenance_lock(&alpha_model).is_err(), "alpha model lock stays held");
        let queue_a = inst.registry.queue_handle("alpha").await.unwrap();
        assert!(queue_a.wall().is_none(), "alpha queue stays open");
        drop(queue_a.acquire().await.expect("alpha queue works after beta restart"));
        let c = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(5)).build().unwrap();
        let chat = c
            .post(format!("http://127.0.0.1:{gw_port}/i/alpha/v1/chat/completions"))
            .json(&json!({"model": "alpha", "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .expect("alpha route answers after beta restart");
        assert_eq!(chat.status().as_u16(), 200);
        assert!(chat.text().await.unwrap().contains("answer from alpha"));
        assert!(plinth_engines::job::process_alive(new_beta_pid), "new beta process is alive");

        let beta_model = lib.root().join("models").join("local/beta/main/beta.gguf".replace('/', std::path::MAIN_SEPARATOR_STR));
        let _ = betaless_cleanup(&app, &inst, &host, alpha_pid, new_beta_pid, &alpha_model, &beta_model).await;
    }

    fn port_free(port: u16) -> bool {
        std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
    }

    async fn wait_until(mut check: impl FnMut() -> bool, within: Duration, what: &str) {
        let deadline = std::time::Instant::now() + within;
        loop {
            if check() {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    fn http_client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(6)).build().unwrap()
    }

    async fn v1_chat(port: u16, model: &str) -> (u16, String) {
        let r = http_client()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .json(&json!({"model": model, "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .expect("loopback chat answers");
        (r.status().as_u16(), r.text().await.unwrap())
    }

    /// Minimal real-process adapter for beta on the single-backend host: launches the real
    /// Windows fake-engine binary and speaks the real loopback HTTP health/chat protocol.
    struct TestBetaAdapter {
        lib: plinth_engines::Library,
        exe: PathBuf,
        alias: String,
    }

    impl EngineAdapter for TestBetaAdapter {
        fn id(&self) -> plinth_engines::types::EngineId {
            plinth_engines::types::EngineId::LlamaCpp
        }
        fn probe_support(&self, _hw: &HardwareFacts) -> Support {
            Support { level: SupportLevel::Works, reasons: vec![], warnings: vec![] }
        }
        fn gpu_plan(&self, _build: &InstalledBuild, _model: &ModelFiles, _hw: &HardwareFacts, opts: &LaunchOptions) -> plinth_engines::GpuPlan {
            plinth_engines::GpuPlan::cpu(opts.tuning.devices.clone().unwrap_or(Devices::Auto), plinth_engines::Supported::Unknown)
        }
        fn discover_existing(&self) -> Vec<FoundBuild> {
            vec![]
        }
        fn discover_existing_readonly(&self) -> Vec<FoundBuild> {
            vec![]
        }
        fn recommend_build(&self, _hw: &HardwareFacts) -> Option<BuildRef> {
            None
        }
        fn install(&self, _version: &BuildRef, _sink: &dyn Progress) -> plinth_engines::Result<InstalledBuild> {
            Err(plinth_engines::Error::Unsupported("fake".into()))
        }
        fn import(&self, _found: &FoundBuild, _sink: &dyn Progress) -> plinth_engines::Result<InstalledBuild> {
            Err(plinth_engines::Error::Unsupported("fake".into()))
        }
        fn installed(&self) -> Vec<InstalledBuild> {
            vec![]
        }
        fn presets(&self) -> Vec<Preset> {
            vec![Preset { id: PresetId::Balanced, label: "Balanced".into(), summary: String::new() }]
        }
        fn plan(&self, model: &ModelFiles, opts: &LaunchOptions) -> plinth_engines::Result<PrepPlan> {
            let dir = self.lib.root().to_path_buf();
            Ok(PrepPlan {
                engine: self.id(),
                model: model.clone(),
                options: opts.clone(),
                build: InstalledBuild {
                    build: BuildRef { engine: self.id(), version: "fake".into(), backend: Backend::Cpu },
                    root: dir.clone(),
                    bin_dir: dir,
                    server_exe: self.exe.clone(),
                    mode: InstallMode::Referenced,
                    commit: None,
                    components: Default::default(),
                },
                steps: vec![],
                extra_disk_bytes: 0,
                warnings: vec![],
                derived: None,
                write_cap: None,
                input_identity: None,
                native_pack: None,
            })
        }
        fn prepare(&self, plan: &PrepPlan, _sink: &dyn Progress) -> plinth_engines::Result<Prepared> {
            Ok(Prepared {
                engine: plan.engine,
                model: plan.model.clone(),
                options: plan.options.clone(),
                build: plan.build.clone(),
                port: plinth_engines::supervisor::free_port().map_err(|e| plinth_engines::Error::Unsupported(e.to_string()))?,
                fingerprint: "fake".into(),
                artifacts: Default::default(),
            })
        }
        fn prepared_readonly(&self, plan: &PrepPlan) -> plinth_engines::Result<Prepared> {
            self.prepare(plan, &NoProgress)
        }
        fn launch_spec(&self, prepared: &Prepared, _preset: &Preset, _hw: &HardwareFacts) -> LaunchSpec {
            LaunchSpec {
                engine: self.id(),
                command: self.exe.clone(),
                args: vec!["--port".into(), prepared.port.to_string(), "--alias".into(), self.alias.clone(), "--chat-text".into(), format!("answer from {}", self.alias)],
                env: Default::default(),
                env_clear: false,
                cwd: self.lib.root().to_path_buf(),
                endpoint: Endpoint { port: prepared.port, health_path: "/health".into(), alias: self.alias.clone() },
                files: vec![],
            }
        }
    }

    fn beta_switch_parts(lib: &plinth_engines::Library, id_b: &str) -> (Arc<TestBetaAdapter>, ModelFiles, LaunchOptions, HardwareFacts, plinth_engines::supervisor::StartOptions) {
        let path = lib.root().join("models").join(id_b.replace('/', std::path::MAIN_SEPARATOR_STR));
        let model = ModelFiles { name: "beta".into(), shards: vec![path.clone()], total_bytes: std::fs::metadata(&path).map(|m| m.len()).unwrap_or(1), facts: Default::default(), companions: vec![] };
        let opts = LaunchOptions { alias: Some("beta".into()), context: Some(512), tuning: Tuning { devices: Some(Devices::Cpu), ..Default::default() }, ..Default::default() };
        let hw = HardwareFacts { gpus: Vec::new(), ram_total_bytes: 16 << 30, ram_free_bytes: Some(8 << 30) };
        let start = plinth_engines::supervisor::StartOptions { ready_timeout: Duration::from_secs(20), poll_interval: Duration::from_millis(25) };
        let adapter = Arc::new(TestBetaAdapter { lib: lib.clone(), exe: plinth_engines::contract::fake::helper_executable(), alias: "beta".into() });
        (adapter, model, opts, hw, start)
    }

    fn equivalent_library_root(root: &Path) -> PathBuf {
        let parent = root.parent().expect("library root has a parent");
        #[cfg(windows)]
        {
            let name = root.file_name().expect("root name").to_string_lossy();
            let alt = if name.chars().any(|c| c.is_ascii_lowercase()) { name.to_ascii_uppercase() } else { name.to_ascii_lowercase() };
            parent.join(alt)
        }
        #[cfg(unix)]
        {
            let link = parent.join("lib-alias");
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink(root, &link).expect("symlink alias to the same library");
            link
        }
    }

    struct RevalidatePrepareGate {
        armed: std::sync::atomic::AtomicBool,
        entered: tokio::sync::Notify,
        release: tokio::sync::Semaphore,
    }
    impl RevalidatePrepareGate {
        fn new() -> Arc<Self> {
            Arc::new(Self { armed: std::sync::atomic::AtomicBool::new(false), entered: tokio::sync::Notify::new(), release: tokio::sync::Semaphore::new(0) })
        }
        fn arm(&self) { self.armed.store(true, Ordering::SeqCst); }
        async fn wait_if_armed(&self) {
            if self.armed.swap(false, Ordering::SeqCst) {
                self.entered.notify_one();
                let _ = self.release.acquire().await;
            }
        }
    }

    struct GatedRealChildLauncher {
        inner: RealChildLauncher,
        gate: Arc<RevalidatePrepareGate>,
    }
    impl plinth_engines::instances::InstanceLauncher for GatedRealChildLauncher {
        fn prepare<'a>(&'a self, definition: &'a plinth_engines::instances::Instance) -> plinth_engines::instances::LaunchFut<'a, Result<plinth_engines::instances::InstanceLaunch, plinth_engines::manage::ManageError>> {
            Box::pin(async move {
                self.gate.wait_if_armed().await;
                self.inner.prepare(definition).await
            })
        }
    }

    async fn gated_desktop_start_rig(t: &tempfile::TempDir, gate: Arc<RevalidatePrepareGate>) -> (Arc<App>, plinth_engines::Library, Arc<crate::real::instances::Instances>, Arc<plinth_engines::host::EngineHost>, String, String) {
        let lib = plinth_engines::Library::new(t.path().join("lib"));
        let id_a = "local/alpha/main/alpha.gguf";
        let id_b = "local/beta/main/beta.gguf";
        for (id, bytes) in [(id_a, &b"GGUF-ALPHA"[..]), (id_b, &b"GGUF-BETA!"[..])] {
            let p = lib.root().join("models").join(id.replace('/', std::path::MAIN_SEPARATOR_STR));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, bytes).unwrap();
            let sha = plinth_core::hash::sha256_file(&p).unwrap().0;
            let alias = if id == id_a { "alpha" } else { "beta" };
            let def = plinth_engines::instances::Instance::new(
                alias,
                None,
                plinth_engines::instances::EngineRef::new(plinth_engines::types::EngineId::LlamaCpp, "b100", plinth_engines::types::Backend::Cpu, None),
                plinth_engines::instances::ModelRef { sha256: Some(sha), library_id: id.into(), name: id.rsplit('/').next().unwrap().into(), size_bytes: bytes.len() as u64, shards: 1 },
                plinth_engines::instances::LaunchParams::default(),
            );
            plinth_engines::instances::InstanceStore::new(&lib).put(&def).unwrap();
        }
        let build_dir = lib.root().join("engines/llama_cpp/b100-cpu");
        std::fs::create_dir_all(&build_dir).unwrap();
        std::fs::write(build_dir.join("llama-server.exe"), b"fake").unwrap();
        std::fs::write(build_dir.join("engine.json"), serde_json::to_vec(&json!({
            "engine": "llama_cpp", "version": "b100", "backend": "cpu", "commit": null, "mode": "downloaded",
            "external_dir": null, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })).unwrap()).unwrap();
        let data = t.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let launcher: Arc<dyn plinth_engines::instances::InstanceLauncher> = Arc::new(GatedRealChildLauncher { inner: RealChildLauncher { lib: lib.clone() }, gate });
        let inst = Arc::new(crate::real::instances::Instances::build(&lib, None, launcher, &data, true).unwrap());
        let gw = plinth_engines::gateway::Gateway::start(plinth_engines::gateway::GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
        let host = Arc::new(plinth_engines::host::EngineHost::new(lib.clone(), gw));
        host.set_adopted_registry(Some(inst.registry.clone()));
        let app = Arc::new(App::for_test(t.path()));
        app.settings.lock().unwrap().active_library = Some(lib.root().to_path_buf());
        *app.slot.lock().await = crate::real::state::Slot::Host(host.clone());
        *app.instances.lock().unwrap() = Some(inst.clone());
        (app, lib, inst, host, id_a.into(), id_b.into())
    }

    async fn cleanup_stale_refusal_rig(
        app: &Arc<App>,
        inst: &Arc<crate::real::instances::Instances>,
        host: &Arc<plinth_engines::host::EngineHost>,
        lib: &plinth_engines::Library,
        beta_pid: Option<u32>,
        beta_port: Option<u16>,
        old_pid: u32,
        alpha_model: &Path,
        beta_model: &Path,
    ) {
        let _ = settings::set(app, json!({"library_root": lib.root().to_string_lossy()})).await;
        let _ = crate::real::cmds::instances_stop_inner(app, None, "alpha").await;
        let _ = crate::real::cmds::instances_stop_inner(app, None, "beta").await;
        let _ = host.stop().await;
        let deadline = std::time::Instant::now() + Duration::from_secs(25);
        loop {
            let ok = !plinth_engines::job::process_alive(old_pid)
                && beta_pid.is_none_or(|p| !plinth_engines::job::process_alive(p))
                && beta_port.is_none_or(port_free)
                && ( !alpha_model.exists() || plinth_engines::mtp::maintenance_lock(alpha_model).is_ok() )
                && plinth_engines::mtp::maintenance_lock(beta_model).is_ok();
            if ok { break; }
            if std::time::Instant::now() >= deadline {
                eprintln!("CLEANUP_TIMEOUT old_alive={} beta_alive={:?} beta_free={:?} alpha_lock_ok={} beta_lock_ok={}",
                    plinth_engines::job::process_alive(old_pid),
                    beta_pid.map(plinth_engines::job::process_alive),
                    beta_port.map(port_free),
                    plinth_engines::mtp::maintenance_lock(alpha_model).is_ok(),
                    plinth_engines::mtp::maintenance_lock(beta_model).is_ok());
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let _ = inst;
    }

    fn assert_beta_preserved_after_refusal(
        beta_alive: bool, beta_bound: bool, beta_lock_held: bool, host_running: &Option<(String, u16)>, backend: Option<u16>,
        beta_port: Option<u16>, http: &(u16, String), summary: &str,
    ) {
        assert!(beta_alive, "healthy beta process stayed alive: {summary}");
        assert!(beta_bound, "healthy beta port stayed bound: {summary}");
        assert!(beta_lock_held, "healthy beta kept its model lock: {summary}");
        assert_eq!(host_running.as_ref().map(|(a, _)| a.as_str()), Some("beta"), "host still publishes the healthy beta: {summary}");
        assert_eq!(backend, beta_port, "gateway backend/route still points at healthy beta: {summary}");
        assert_eq!(http.0, 200, "loopback HTTP still serves healthy beta: {summary} body={}", http.1);
        assert!(http.1.contains("answer from beta"), "healthy beta answered over loopback HTTP: {summary} body={}", http.1);
    }

    /// Devin new 0001: a desktop `instances_start(alpha)` that cached `AlreadyRunning` while a
    /// host switch paused later re-prepares alpha under `host.operation`. If the active library
    /// switches while that revalidated preparation awaits, the stale start must refuse BEFORE
    /// stopping the healthy beta backend that the switch published.
    #[tokio::test(flavor = "current_thread")]
    async fn devin_new_0001_library_switch_during_stale_revalidation_keeps_healthy_beta_serving() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let prepare_gate = RevalidatePrepareGate::new();
        let (app, lib, inst, host, id_a, id_b) = gated_desktop_start_rig(&t, prepare_gate.clone()).await;
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts adopted");
        let runner_a = inst.registry.runner_handle("alpha").await.unwrap();
        let old_gen = runner_a.view().generation;
        let old_pid = runner_a.view().pid.unwrap();
        let alpha_model = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let beta_model = lib.root().join("models").join(id_b.replace('/', std::path::MAIN_SEPARATOR_STR));
        let gw_port = host.gateway.addr().port();

        let switch_gate = host.gate("switch.locked");
        let (adapter, model, opts, hw, start) = beta_switch_parts(&lib, &id_b);
        let switch = tokio::spawn({
            let host = host.clone();
            async move { host.switch_to_ready(adapter, &model, &opts, PresetId::Balanced, &hw, &start, &NoProgress, LoadOrigin::Manual, None).await }
        });
        tokio::time::timeout(Duration::from_secs(10), switch_gate.reached()).await.expect("switch paused at switch.locked");
        prepare_gate.arm();
        let start_task = tokio::spawn({
            let app = app.clone();
            async move { crate::real::cmds::instances_start_inner(&app, None, "alpha").await }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        let alpha_alive_at_entry = plinth_engines::job::process_alive(old_pid);
        switch_gate.open();
        let switch_res = tokio::time::timeout(Duration::from_secs(30), switch).await.expect("switch joins").expect("switch task");
        let beta_port = switch_res.as_ref().ok().map(|r| r.spec.endpoint.port);
        let beta_pid = switch_res.as_ref().ok().and_then(|r| r.status.pid);
        tokio::time::timeout(Duration::from_secs(10), prepare_gate.entered.notified()).await.expect("start reaches revalidation preparation");
        let beta_healthy_before = beta_pid.is_some_and(plinth_engines::job::process_alive)
            && beta_port.is_some_and(|p| !port_free(p))
            && host.gateway.backend().map(|b| b.port) == beta_port;
        let beta_before_detail = format!(
            "alive={} bound={} route={:?} beta_port={:?}",
            beta_pid.is_some_and(plinth_engines::job::process_alive),
            beta_port.is_some_and(|p| !port_free(p)),
            host.gateway.backend().map(|b| b.port),
            beta_port,
        );
        let root_b = t.path().join("lib-b");
        std::fs::create_dir_all(&root_b).unwrap();
        settings::set(&app, json!({"library_root": root_b.to_string_lossy()})).await.expect("active library switches during revalidation preparation");
        prepare_gate.release.add_permits(1);
        let start_res = tokio::time::timeout(Duration::from_secs(30), start_task).await.expect("start joins").expect("join task");
        let alpha_gen_after = runner_a.view().generation;
        let beta_alive = beta_pid.is_some_and(plinth_engines::job::process_alive);
        let beta_bound = beta_port.is_some_and(|p| !port_free(p));
        let beta_lock_held = plinth_engines::mtp::maintenance_lock(&beta_model).is_err();
        let host_running = host.running().map(|r| (r.alias.clone(), r.port));
        let backend = host.gateway.backend().map(|b| b.port);
        let http = v1_chat(gw_port, "beta").await;
        let summary = format!(
            "start_err={:?} beta_pid={:?} beta_port={:?} host_running={:?} backend={:?} alpha_gen={} alpha_pid={:?} before=[{}] http={} body={}",
            start_res.as_ref().err().map(|e| e.coded.code), beta_pid, beta_port,
            host_running, backend, alpha_gen_after, runner_a.view().pid, beta_before_detail, http.0, http.1,
        );
        cleanup_stale_refusal_rig(&app, &inst, &host, &lib, beta_pid, beta_port, old_pid, &alpha_model, &beta_model).await;
        assert!(alpha_alive_at_entry, "alpha was healthy while the desktop start waited on host.operation: {summary}");
        assert!(switch_res.as_ref().is_ok_and(|r| r.spec.endpoint.alias == "beta"), "concurrent switch published beta: {summary}");
        assert!(beta_healthy_before, "healthy beta was serving before the library switch: {summary}");
        assert_eq!(start_res.as_ref().err().map(|e| e.coded.code), Some(Code::InstanceInvalid), "changed library must refuse the stale start: {summary}");
        assert_eq!(alpha_gen_after, old_gen, "no replacement alpha was started: {summary}");
        assert_beta_preserved_after_refusal(beta_alive, beta_bound, beta_lock_held, &host_running, backend, beta_port, &http, &summary);
    }

    /// Devin new 0001 (definition identity): changing the instance definition while the stale
    /// start re-prepares must refuse before the healthy beta backend is stopped; the new
    /// definition is never started after beta has gone offline.
    #[tokio::test(flavor = "current_thread")]
    async fn devin_new_0001_definition_change_during_stale_revalidation_keeps_healthy_beta_serving() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let prepare_gate = RevalidatePrepareGate::new();
        let (app, lib, inst, host, id_a, id_b) = gated_desktop_start_rig(&t, prepare_gate.clone()).await;
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts adopted");
        let runner_a = inst.registry.runner_handle("alpha").await.unwrap();
        let old_pid = runner_a.view().pid.unwrap();
        let alpha_model = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let beta_model = lib.root().join("models").join(id_b.replace('/', std::path::MAIN_SEPARATOR_STR));
        let gw_port = host.gateway.addr().port();

        let switch_gate = host.gate("switch.locked");
        let (adapter, model, opts, hw, start) = beta_switch_parts(&lib, &id_b);
        let switch = tokio::spawn({
            let host = host.clone();
            async move { host.switch_to_ready(adapter, &model, &opts, PresetId::Balanced, &hw, &start, &NoProgress, LoadOrigin::Manual, None).await }
        });
        tokio::time::timeout(Duration::from_secs(10), switch_gate.reached()).await.expect("switch paused at switch.locked");
        prepare_gate.arm();
        let start_task = tokio::spawn({
            let app = app.clone();
            async move { crate::real::cmds::instances_start_inner(&app, None, "alpha").await }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        switch_gate.open();
        let switch_res = tokio::time::timeout(Duration::from_secs(30), switch).await.expect("switch joins").expect("switch task");
        let beta_port = switch_res.as_ref().ok().map(|r| r.spec.endpoint.port);
        let beta_pid = switch_res.as_ref().ok().and_then(|r| r.status.pid);
        tokio::time::timeout(Duration::from_secs(10), prepare_gate.entered.notified()).await.expect("start reaches revalidation preparation");
        let store = plinth_engines::instances::InstanceStore::new(&lib);
        let mut changed = store.get("alpha").expect("alpha definition");
        changed.launch.context = Some(4096);
        store.put(&changed).expect("definition edited while revalidation awaits");
        prepare_gate.release.add_permits(1);
        let start_res = tokio::time::timeout(Duration::from_secs(30), start_task).await.expect("start joins").expect("join task");
        let beta_alive = beta_pid.is_some_and(plinth_engines::job::process_alive);
        let beta_bound = beta_port.is_some_and(|p| !port_free(p));
        let beta_lock_held = plinth_engines::mtp::maintenance_lock(&beta_model).is_err();
        let host_running = host.running().map(|r| (r.alias.clone(), r.port));
        let backend = host.gateway.backend().map(|b| b.port);
        let http = v1_chat(gw_port, "beta").await;
        let summary = format!(
            "start_err={:?} beta_pid={:?} beta_port={:?} host_running={:?} backend={:?} http={} body={}",
            start_res.as_ref().err().map(|e| e.coded.code), beta_pid, beta_port,
            host_running, backend, http.0, http.1,
        );
        cleanup_stale_refusal_rig(&app, &inst, &host, &lib, beta_pid, beta_port, old_pid, &alpha_model, &beta_model).await;
        assert_eq!(start_res.as_ref().err().map(|e| e.coded.code), Some(Code::InstanceInvalid), "definition edited during preparation must refuse: {summary}");
        assert_beta_preserved_after_refusal(beta_alive, beta_bound, beta_lock_held, &host_running, backend, beta_port, &http, &summary);
    }

    /// Devin new 0001 / no check-then-switch window: pause the desktop start after `AlreadyRunning`
    /// revalidation and before any healthy backend may be stopped, delete the actual prepared
    /// target, then let it continue. The start must re-verify the real target under the library
    /// switch guard and refuse before stopping healthy beta.
    #[tokio::test(flavor = "current_thread")]
    async fn devin_new_0001_changed_target_before_stop_keeps_healthy_beta_serving() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_start_rig(&t).await;
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts adopted");
        let runner_a = inst.registry.runner_handle("alpha").await.unwrap();
        let old_pid = runner_a.view().pid.unwrap();
        let alpha_model = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let beta_model = lib.root().join("models").join(id_b.replace('/', std::path::MAIN_SEPARATOR_STR));
        let gw_port = host.gateway.addr().port();

        let switch_gate = host.gate("switch.locked");
        let (adapter, model, opts, hw, start) = beta_switch_parts(&lib, &id_b);
        let switch = tokio::spawn({
            let host = host.clone();
            async move { host.switch_to_ready(adapter, &model, &opts, PresetId::Balanced, &hw, &start, &NoProgress, LoadOrigin::Manual, None).await }
        });
        tokio::time::timeout(Duration::from_secs(10), switch_gate.reached()).await.expect("switch paused at switch.locked");
        let stop_gate = app.test_gate("instances.before.stop");
        let start_task = tokio::spawn({
            let app = app.clone();
            async move { crate::real::cmds::instances_start_inner(&app, None, "alpha").await }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        switch_gate.open();
        let switch_res = tokio::time::timeout(Duration::from_secs(30), switch).await.expect("switch joins").expect("switch task");
        let beta_port = switch_res.as_ref().ok().map(|r| r.spec.endpoint.port);
        let beta_pid = switch_res.as_ref().ok().and_then(|r| r.status.pid);
        tokio::time::timeout(Duration::from_secs(15), stop_gate.reached()).await.expect("start reaches pre-stop validation");
        std::fs::remove_file(&alpha_model).expect("actual alpha2 target is removed before stop");
        stop_gate.open();
        let start_res = tokio::time::timeout(Duration::from_secs(30), start_task).await.expect("start joins").expect("join task");
        let beta_alive = beta_pid.is_some_and(plinth_engines::job::process_alive);
        let beta_bound = beta_port.is_some_and(|p| !port_free(p));
        let beta_lock_held = plinth_engines::mtp::maintenance_lock(&beta_model).is_err();
        let host_running = host.running().map(|r| (r.alias.clone(), r.port));
        let backend = host.gateway.backend().map(|b| b.port);
        let http = v1_chat(gw_port, "beta").await;
        let summary = format!(
            "start_err={:?} beta_pid={:?} beta_port={:?} host_running={:?} backend={:?} http={} body={}",
            start_res.as_ref().err().map(|e| e.coded.code), beta_pid, beta_port,
            host_running, backend, http.0, http.1,
        );
        cleanup_stale_refusal_rig(&app, &inst, &host, &lib, beta_pid, beta_port, old_pid, &alpha_model, &beta_model).await;
        assert!(start_res.is_err(), "a vanished actual target must refuse the stale start: {summary}");
        assert_beta_preserved_after_refusal(beta_alive, beta_bound, beta_lock_held, &host_running, backend, beta_port, &http, &summary);
    }

    /// r4969346007: a desktop `instances_start` that cached `AlreadyRunning` before waiting on
    /// `host.operation` must revalidate that identity/generation under the lock. After a concurrent
    /// gateway/host switch to beta, the stale alpha row is discarded and alpha is freshly prepared,
    /// started and published; the gateway is never left with no backend.
    #[tokio::test(flavor = "current_thread")]
    async fn r4969346007_stale_already_running_revalidates_and_starts_fresh_alpha() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_start_rig(&t).await;
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts adopted");
        let runner_a = inst.registry.runner_handle("alpha").await.unwrap();
        let old_gen = runner_a.view().generation;
        let old_port = runner_a.view().port.unwrap();
        let old_pid = runner_a.view().pid.unwrap();
        let alpha_model = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let beta_model = lib.root().join("models").join(id_b.replace('/', std::path::MAIN_SEPARATOR_STR));
        let gw_port = host.gateway.addr().port();

        let gate = host.gate("switch.locked");
        let (adapter, model, opts, hw, start) = beta_switch_parts(&lib, &id_b);
        let switch = tokio::spawn({
            let host = host.clone();
            async move { host.switch_to_ready(adapter, &model, &opts, PresetId::Balanced, &hw, &start, &NoProgress, LoadOrigin::Manual, None).await }
        });
        tokio::time::timeout(Duration::from_secs(10), gate.reached()).await.expect("switch reaches switch.locked");
        let start_task = tokio::spawn({
            let app = app.clone();
            async move { crate::real::cmds::instances_start_inner(&app, None, "alpha").await }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        let alpha_still_at_entry = plinth_engines::job::process_alive(old_pid);
        gate.open();
        let switch_res = tokio::time::timeout(Duration::from_secs(30), switch).await.expect("switch joins").expect("switch task");
        let beta_pid = switch_res.as_ref().ok().and_then(|r| r.status.pid);
        let beta_port = switch_res.as_ref().ok().map(|r| r.spec.endpoint.port);
        let start_res = tokio::time::timeout(Duration::from_secs(30), start_task).await.expect("start joins").expect("start task");
        let alpha_now = inst.registry.get("alpha").await.unwrap();
        let new_gen = alpha_now.view.generation;
        let new_port = alpha_now.view.port;
        let new_pid = alpha_now.view.pid;
        let new_alive = new_pid.is_some_and(plinth_engines::job::process_alive);
        let host_running = host.running().map(|r| (r.alias.clone(), r.port));
        let backend = host.gateway.backend().map(|b| b.port);
        let adopted = host.adopted_run().map(|a| a.runner_generation);
        let queue = inst.registry.queue_handle("alpha").await.unwrap();
        let queue_open = queue.wall().is_none();
        let (http_status, http_body) = v1_chat(gw_port, "alpha").await;

        let _ = crate::real::cmds::instances_stop_inner(&app, None, "alpha").await;
        let _ = host.stop().await;
        wait_until(|| {
            !plinth_engines::job::process_alive(old_pid)
                && port_free(old_port)
                && new_pid.is_none_or(|p| !plinth_engines::job::process_alive(p))
                && new_port.is_none_or(port_free)
                && plinth_engines::mtp::maintenance_lock(&alpha_model).is_ok()
                && beta_pid.is_none_or(|p| !plinth_engines::job::process_alive(p))
                && beta_port.is_none_or(port_free)
                && plinth_engines::mtp::maintenance_lock(&beta_model).is_ok()
        }, Duration::from_secs(20), "r4969346007 cleanup").await;

        assert!(alpha_still_at_entry, "alpha stays healthy while desktop start waits on host.operation");
        assert!(switch_res.as_ref().is_ok_and(|r| r.spec.endpoint.alias == "beta"), "concurrent host switch to beta succeeds: {:?}", switch_res.as_ref().err().map(|e| e.to_string()));
        let out = match start_res {
            Ok(out) => out,
            Err(e) => panic!("stale AlreadyRunning must be revalidated and alpha restarted: {}", e.english()),
        };
        assert_eq!(out["state"], "running", "{out}");
        assert!(new_gen > old_gen, "fresh alpha generation");
        assert!(new_alive, "alpha2 alive");
        assert_eq!(host_running.as_ref().map(|(a, _)| a.as_str()), Some("alpha"), "host publishes alpha2");
        assert_eq!(backend, new_port, "gateway backend is alpha2");
        assert_eq!(adopted, Some(new_gen), "adopted identity is alpha2");
        assert!(queue_open, "alpha queue is open");
        assert_eq!(http_status, 200, "HTTP serves alpha2: {http_body}");
        assert!(http_body.contains("answer from alpha"), "alpha2 answered: {http_body}");
    }

    /// r4969346007: when the stale `AlreadyRunning` row is invalid and the fresh successor cannot
    /// be prepared, the healthy beta published by the concurrent switch must not be stopped first.
    #[tokio::test(flavor = "current_thread")]
    async fn r4969346007_stale_successor_failure_keeps_healthy_beta_online() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_start_rig(&t).await;
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts adopted");
        let runner_a = inst.registry.runner_handle("alpha").await.unwrap();
        let old_pid = runner_a.view().pid.unwrap();
        let alpha_model = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let beta_model = lib.root().join("models").join(id_b.replace('/', std::path::MAIN_SEPARATOR_STR));
        let gw_port = host.gateway.addr().port();

        let gate = host.gate("switch.locked");
        let (adapter, model, opts, hw, start) = beta_switch_parts(&lib, &id_b);
        let switch = tokio::spawn({
            let host = host.clone();
            async move { host.switch_to_ready(adapter, &model, &opts, PresetId::Balanced, &hw, &start, &NoProgress, LoadOrigin::Manual, None).await }
        });
        tokio::time::timeout(Duration::from_secs(10), gate.reached()).await.expect("switch reaches switch.locked");
        let start_task = tokio::spawn({
            let app = app.clone();
            async move { crate::real::cmds::instances_start_inner(&app, None, "alpha").await }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        let alpha_still_at_entry = plinth_engines::job::process_alive(old_pid);
        std::fs::remove_file(&alpha_model).unwrap();
        gate.open();
        let switch_res = tokio::time::timeout(Duration::from_secs(30), switch).await.expect("switch joins").expect("switch task");
        let beta_pid = switch_res.as_ref().ok().and_then(|r| r.status.pid);
        let beta_port = switch_res.as_ref().ok().map(|r| r.spec.endpoint.port);
        let start_res = tokio::time::timeout(Duration::from_secs(30), start_task).await.expect("start joins").expect("start task");
        let host_running = host.running().map(|r| (r.alias.clone(), r.port));
        let backend = host.gateway.backend().map(|b| b.port);
        let beta_alive = beta_pid.is_some_and(plinth_engines::job::process_alive);
        let beta_bound = beta_port.is_some_and(|p| !port_free(p));
        let (http_status, http_body) = v1_chat(gw_port, "beta").await;

        let _ = host.stop().await;
        wait_until(|| {
            !plinth_engines::job::process_alive(old_pid)
                && beta_pid.is_none_or(|p| !plinth_engines::job::process_alive(p))
                && beta_port.is_none_or(port_free)
                && plinth_engines::mtp::maintenance_lock(&beta_model).is_ok()
        }, Duration::from_secs(20), "stale failure cleanup").await;

        assert!(alpha_still_at_entry, "alpha healthy when desktop start waits");
        assert!(switch_res.as_ref().is_ok_and(|r| r.spec.endpoint.alias == "beta"), "switch beta succeeds");
        assert_eq!(start_res.as_ref().err().map(|e| e.coded.code), Some(Code::ModelFilesMissing), "stale already-running must be re-prepared under the lock: {:?}", start_res.as_ref().err().map(|e| e.english()));
        assert!(beta_alive, "healthy beta process was not stopped first");
        assert!(beta_bound, "healthy beta port stayed bound");
        assert_eq!(host_running.as_ref().map(|(a, _)| a.as_str()), Some("beta"), "host still publishes beta");
        assert_eq!(backend, beta_port, "gateway backend still beta");
        assert_eq!(http_status, 200, "HTTP still serves beta: {http_body}");
        assert!(http_body.contains("answer from beta"), "beta answered: {http_body}");
    }

    /// r4969346023: active library changes while the approved start is running and cleanup returns
    /// CleanupStuck. The command must report `stop_failed` truthfully, keep the exact runner token
    /// and its process/port/model lock under control (retryable stop), keep the queue walled, and
    /// never publish the unapproved instance. After the fault window the exact retry releases it
    /// and the successor beta starts and serves HTTP.
    #[tokio::test(flavor = "current_thread")]
    async fn r4969346023_library_change_cleanup_stuck_is_truthful_and_retryable() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_start_rig(&t).await;
        let root_b = t.path().join("lib-b");
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        let runner = inst.registry.runner_handle("alpha").await.unwrap();
        runner.fail_next_job_query_for_tests(Duration::from_secs(4));
        runner.set_stop_confirm_margin_for_tests(Duration::from_millis(150));
        let alpha_model = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let beta_model = lib.root().join("models").join(id_b.replace('/', std::path::MAIN_SEPARATOR_STR));
        let gate = app.test_gate("adopted.after.start");
        let task = tokio::spawn({
            let (app, matched) = (app.clone(), matched_a.clone());
            async move { start_adopted_inner(&app, None, &matched, None).await }
        });
        tokio::time::timeout(Duration::from_secs(10), gate.reached()).await.expect("start reaches adopted.after.start");
        let token = runner.token();
        let view_at = runner.view();
        let pid = view_at.pid.expect("alpha pid");
        let port = view_at.port.expect("alpha port");
        settings::set(&app, json!({"library_root": root_b.to_string_lossy()})).await.expect("switch active library during start");
        gate.open();
        let result = tokio::time::timeout(Duration::from_secs(20), task).await.expect("start returns").expect("join");
        let after = runner.view();
        let token_after = runner.token();
        let queue = inst.registry.queue_handle("alpha").await.unwrap();
        let queue_wall = queue.wall();
        let acquire_after = queue.acquire().await.err();
        let host_clean = host.adopted_run().is_none() && host.running().is_none() && host.gateway.backend().is_none();
        let page_state = app.instance.lock().unwrap().state;
        let alive_after = plinth_engines::job::process_alive(pid);
        let bound_after = !port_free(port);
        let lock_held = plinth_engines::mtp::maintenance_lock(&alpha_model).is_err();
        let err_code = result.as_ref().err().map(|e| e.coded.code);
        let err_detail = result.as_ref().err().map(|e| e.coded.params.get("detail").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| e.english())).unwrap_or_default();
        let retry_while = tokio::time::timeout(Duration::from_secs(5), crate::real::cmds::instances_stop_inner(&app, None, "alpha")).await.expect("retry returns");
        let retry_while_code = retry_while.as_ref().err().map(|e| e.coded.code);
        let retry_while_err = retry_while.as_ref().err().map(|e| e.coded.params.get("detail").and_then(Value::as_str).unwrap_or("").to_string());
        let _ = http_client().post(format!("http://127.0.0.1:{port}/shutdown")).send().await;
        wait_until(|| {
            !plinth_engines::job::process_alive(pid)
                && port_free(port)
                && plinth_engines::mtp::maintenance_lock(&alpha_model).is_ok()
                && runner.view().state == RunnerState::Stopped
        }, Duration::from_secs(25), "cleanup stuck release").await;
        let token_same = runner.token() == token;
        let retry_after = tokio::time::timeout(Duration::from_secs(10), instances::stop_generation(&inst, "alpha", token)).await.expect("retry after returns");
        let (adapter, model, opts, hw, start) = beta_switch_parts(&lib, &id_b);
        let switch_res = tokio::time::timeout(Duration::from_secs(25), host.switch_to_ready(adapter, &model, &opts, PresetId::Balanced, &hw, &start, &NoProgress, LoadOrigin::Manual, None)).await.expect("beta switch returns");
        let beta_port = switch_res.as_ref().ok().map(|r| r.spec.endpoint.port);
        let beta_pid = switch_res.as_ref().ok().and_then(|r| r.status.pid);
        let host_running = host.running().map(|r| (r.alias.clone(), r.port));
        let backend = host.gateway.backend().map(|b| b.port);
        let gw_port = host.gateway.addr().port();
        let (http_status, http_body) = v1_chat(gw_port, "beta").await;
        let _ = host.stop().await;
        wait_until(|| {
            beta_pid.is_none_or(|p| !plinth_engines::job::process_alive(p))
                && beta_port.is_none_or(port_free)
                && plinth_engines::mtp::maintenance_lock(&beta_model).is_ok()
        }, Duration::from_secs(20), "beta cleanup").await;

        assert_eq!(err_code, Some(Code::StopFailed), "CleanupStuck must be reported truthfully: {err_detail}");
        assert!(err_detail.contains("still running") || err_detail.contains("cleanup"), "detail names the stuck cleanup: {err_detail}");
        assert_eq!(after.state, RunnerState::Stopping, "runner stays truthfully stopping");
        assert!(!after.is_published(), "unapproved instance was never published");
        assert_eq!(token_after, token, "exact runner identity/generation kept");
        assert_eq!(queue_wall, Some(plinth_engines::instances::registry::QueueRefusal::Stopping), "queue stays walled Stopping after the late Running event");
        assert_eq!(acquire_after, Some(plinth_engines::instances::registry::QueueRefusal::Stopping), "queue refuses while cleanup is stuck");
        assert!(host_clean, "host route/publication stays empty for the unapproved instance");
        assert_ne!(page_state, "running", "page does not claim the unapproved instance is running");
        assert!(alive_after && bound_after && lock_held, "process, port and model lock stay owned by the exact runner");
        assert_eq!(retry_while_code, Some(Code::StopFailed), "desktop stop while the library is switched still reports CleanupStuck truthfully: {:?}", retry_while_err);
        assert!(retry_while_err.as_deref().is_some_and(|d| !d.is_empty()), "retry while still stuck keeps the cleanup detail");
        assert!(token_same, "cleanup retains the exact runner token");
        assert!(retry_after.is_ok(), "the exact stop retry succeeds once cleanup completes: {:?}", retry_after.err().map(|e| e.english()));
        assert!(switch_res.is_ok(), "beta switch succeeds after alpha cleanup: {:?}", switch_res.err().map(|e| e.to_string()));
        assert_eq!(host_running.as_ref().map(|(a, _)| a.as_str()), Some("beta"));
        assert_eq!(backend, beta_port);
        assert_eq!(http_status, 200, "HTTP serves beta after cleanup: {http_body}");
        assert!(http_body.contains("answer from beta"));
    }

    /// r4969346023: while the unapproved runner's cleanup is still stuck, a host/auto-load
    /// switch to beta must refuse with `stop_failed` instead of starting beta alongside the orphan.
    #[tokio::test(flavor = "current_thread")]
    async fn r4969346023_pending_cleanup_blocks_host_switch_alongside_orphan() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_start_rig(&t).await;
        let root_b = t.path().join("lib-b");
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        let runner = inst.registry.runner_handle("alpha").await.unwrap();
        runner.fail_next_job_query_for_tests(Duration::from_secs(3));
        runner.set_stop_confirm_margin_for_tests(Duration::from_millis(150));
        let alpha_model = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let beta_model = lib.root().join("models").join(id_b.replace('/', std::path::MAIN_SEPARATOR_STR));
        let gate = app.test_gate("adopted.after.start");
        let task = tokio::spawn({
            let (app, matched) = (app.clone(), matched_a.clone());
            async move { start_adopted_inner(&app, None, &matched, None).await }
        });
        tokio::time::timeout(Duration::from_secs(10), gate.reached()).await.expect("start reaches adopted.after.start");
        let token = runner.token();
        let pid = runner.view().pid.unwrap();
        let port = runner.view().port.unwrap();
        settings::set(&app, json!({"library_root": root_b.to_string_lossy()})).await.expect("switch active library during start");
        gate.open();
        let result = tokio::time::timeout(Duration::from_secs(20), task).await.expect("start returns").expect("join");
        let alpha_alive = plinth_engines::job::process_alive(pid);
        let alpha_bound = !port_free(port);
        let alpha_lock = plinth_engines::mtp::maintenance_lock(&alpha_model).is_err();
        let (adapter, model, opts, hw, start) = beta_switch_parts(&lib, &id_b);
        let switch_res = tokio::time::timeout(Duration::from_secs(20), host.switch_to_ready(adapter, &model, &opts, PresetId::Balanced, &hw, &start, &NoProgress, LoadOrigin::Manual, None)).await.expect("beta switch returns");
        let beta_pid = switch_res.as_ref().ok().and_then(|r| r.status.pid);
        let beta_port = switch_res.as_ref().ok().map(|r| r.spec.endpoint.port);
        let host_running = host.running().map(|r| (r.alias.clone(), r.port));
        let backend = host.gateway.backend().map(|b| b.port);
        let alpha_still = plinth_engines::job::process_alive(pid) && !port_free(port) && plinth_engines::mtp::maintenance_lock(&alpha_model).is_err();
        let _ = host.stop().await;
        let _ = http_client().post(format!("http://127.0.0.1:{port}/shutdown")).send().await;
        wait_until(|| {
            !plinth_engines::job::process_alive(pid)
                && port_free(port)
                && plinth_engines::mtp::maintenance_lock(&alpha_model).is_ok()
                && beta_pid.is_none_or(|p| !plinth_engines::job::process_alive(p))
                && beta_port.is_none_or(port_free)
                && plinth_engines::mtp::maintenance_lock(&beta_model).is_ok()
                && runner.view().state == RunnerState::Stopped
        }, Duration::from_secs(25), "pending cleanup switch cleanup").await;
        let _ = instances::stop_generation(&inst, "alpha", token).await;

        assert_eq!(result.as_ref().err().map(|e| e.coded.code), Some(Code::StopFailed), "initial refusal is truthfully StopFailed: {:?}", result.as_ref().err().map(|e| e.english()));
        assert_eq!(switch_res.as_ref().err().map(|e| e.coded().code), Some(Code::StopFailed), "switch must not start alongside an unapproved cleanup-stuck runner: {:?}", switch_res.as_ref().err().map(|e| e.to_string()));
        assert!(beta_pid.is_none(), "no beta process started while alpha cleanup was stuck");
        assert!(host_running.is_none() && backend.is_none(), "no beta publication/backend while alpha is stuck");
        assert!(alpha_alive && alpha_bound && alpha_lock && alpha_still, "alpha process, port and model lock preserved under the blocker");
    }

    /// r4969346023: the full desktop `instances_start` path also refuses a single-backend successor
    /// while an unadopted cleanup-stuck runner exists; it never starts beta alongside the orphan.
    #[tokio::test(flavor = "current_thread")]
    async fn r4969346023_desktop_start_refuses_while_unadopted_cleanup_stuck() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_start_rig(&t).await;
        let root_b = t.path().join("lib-b");
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        let runner = inst.registry.runner_handle("alpha").await.unwrap();
        runner.fail_next_job_query_for_tests(Duration::from_secs(3));
        runner.set_stop_confirm_margin_for_tests(Duration::from_millis(150));
        let alpha_model = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let beta_model = lib.root().join("models").join(id_b.replace('/', std::path::MAIN_SEPARATOR_STR));
        let gate = app.test_gate("adopted.after.start");
        let task = tokio::spawn({
            let (app, matched) = (app.clone(), matched_a.clone());
            async move { start_adopted_inner(&app, None, &matched, None).await }
        });
        tokio::time::timeout(Duration::from_secs(10), gate.reached()).await.expect("start reaches adopted.after.start");
        let token = runner.token();
        let pid = runner.view().pid.unwrap();
        let port = runner.view().port.unwrap();
        settings::set(&app, json!({"library_root": root_b.to_string_lossy()})).await.expect("switch active library during start");
        gate.open();
        let _ = tokio::time::timeout(Duration::from_secs(20), task).await.expect("start returns").expect("join");
        settings::set(&app, json!({"library_root": lib.root().to_string_lossy()})).await.expect("switch active library back for desktop start");
        let start_res = tokio::time::timeout(Duration::from_secs(20), crate::real::cmds::instances_start_inner(&app, None, "beta")).await.expect("desktop start returns");
        let beta_view = inst.registry.get("beta").await.unwrap().view;
        let beta_pid = beta_view.pid;
        let beta_port = beta_view.port;
        let host_clean = host.adopted_run().is_none() && host.running().is_none() && host.gateway.backend().is_none();
        let beta_lock_free = plinth_engines::mtp::maintenance_lock(&beta_model).is_ok();
        let alpha_stuck = plinth_engines::job::process_alive(pid) && !port_free(port) && plinth_engines::mtp::maintenance_lock(&alpha_model).is_err();
        if beta_pid.is_some() {
            let _ = crate::real::cmds::instances_stop_inner(&app, None, "beta").await;
        }
        let _ = host.stop().await;
        let _ = http_client().post(format!("http://127.0.0.1:{port}/shutdown")).send().await;
        wait_until(|| {
            !plinth_engines::job::process_alive(pid)
                && port_free(port)
                && plinth_engines::mtp::maintenance_lock(&alpha_model).is_ok()
                && beta_pid.is_none_or(|p| !plinth_engines::job::process_alive(p))
                && beta_port.is_none_or(port_free)
                && plinth_engines::mtp::maintenance_lock(&beta_model).is_ok()
                && runner.view().state == RunnerState::Stopped
        }, Duration::from_secs(25), "desktop start guard cleanup").await;
        let _ = instances::stop_generation(&inst, "alpha", token).await;

        assert_eq!(start_res.as_ref().err().map(|e| e.coded.code), Some(Code::StopFailed), "desktop start refuses truthfully: {:?}", start_res.as_ref().err().map(|e| e.english()));
        assert_eq!(beta_view.state, RunnerState::Stopped, "beta never started beside the stuck alpha");
        assert!(!beta_view.is_published());
        assert!(host_clean, "nothing was published for the refused successor");
        assert!(beta_lock_free, "refused beta preparation released its model lock");
        assert!(alpha_stuck, "stuck alpha keeps process, port and model lock");
    }

    /// r4968207048 desktop side: a real desktop restart waiting on the host operation while a gateway
    /// switch pauses at `switch.probing` must serialize after the switch and finish with a fresh alpha
    /// owning process/port/model lock/queue/route. Previously the restart stopped beta and failed
    /// `instance_invalid` on stale diagnostics, leaving the gateway with no backend and HTTP 503.
    #[tokio::test(flavor = "current_thread")]
    async fn r4968207048_switch_probing_concurrent_desktop_restart_keeps_route() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_start_rig(&t).await;
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts adopted");
        let runner_a = inst.registry.runner_handle("alpha").await.unwrap();
        let old_gen = runner_a.view().generation;
        let alpha1_port = runner_a.view().port.unwrap();
        let alpha1_pid = runner_a.view().pid.unwrap();
        let alpha_model = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let beta_model = lib.root().join("models").join(id_b.replace('/', std::path::MAIN_SEPARATOR_STR));
        let queue_a = inst.registry.queue_handle("alpha").await.unwrap();
        let gw_port = host.gateway.addr().port();
        assert!(queue_a.wall().is_none());

        let gate = host.gate("switch.probing");
        let (adapter, model, opts, hw, start) = beta_switch_parts(&lib, &id_b);
        let switch = tokio::spawn({
            let host = host.clone();
            async move { host.switch_to_ready(adapter, &model, &opts, PresetId::Balanced, &hw, &start, &NoProgress, LoadOrigin::Manual, None).await }
        });
        tokio::time::timeout(Duration::from_secs(10), gate.reached()).await.expect("switch reaches switch.probing");
        let old_stopped_at_probe = !plinth_engines::job::process_alive(alpha1_pid) && port_free(alpha1_port) && plinth_engines::mtp::maintenance_lock(&alpha_model).is_ok();
        let mut restart = tokio::spawn({
            let app = app.clone();
            async move { crate::real::cmds::instances_restart_inner(&app, None, "alpha").await }
        });
        let early = tokio::time::timeout(Duration::from_millis(500), &mut restart).await;
        let mid = inst.registry.get("alpha").await.unwrap();
        let alpha_not_started_at_probe = !mid.view.is_published() && mid.view.generation == old_gen && host.running().is_none();
        gate.open();
        let switch_res = tokio::time::timeout(Duration::from_secs(30), switch).await.expect("switch joins").expect("switch task");
        let beta_port = switch_res.as_ref().ok().map(|r| r.spec.endpoint.port);
        let beta_pid = switch_res.as_ref().ok().and_then(|r| r.status.pid);
        let restart_res = tokio::time::timeout(Duration::from_secs(30), restart).await.expect("restart joins").expect("restart task");
        let alpha_after = inst.registry.get("alpha").await.unwrap();
        let alpha2_published = alpha_after.view.is_published();
        let alpha2_gen = alpha_after.view.generation;
        let alpha2_port = alpha_after.view.port;
        let alpha2_pid = alpha_after.view.pid;
        let host_running = host.running().map(|r| (r.alias.clone(), r.port));
        let backend = host.gateway.backend().map(|b| b.port);
        let adopted = host.adopted_run().map(|a| a.runner_generation);
        let queue_open = queue_a.wall().is_none();
        let (http_status, http_body) = v1_chat(gw_port, "alpha").await;

        let _ = crate::real::cmds::instances_stop_inner(&app, None, "alpha").await;
        let _ = host.stop().await;
        wait_until(|| {
            !plinth_engines::job::process_alive(alpha1_pid)
                && alpha2_pid.is_none_or(|p| !plinth_engines::job::process_alive(p))
                && alpha2_port.is_none_or(port_free)
                && plinth_engines::mtp::maintenance_lock(&alpha_model).is_ok()
                && beta_pid.is_none_or(|p| !plinth_engines::job::process_alive(p))
                && beta_port.is_none_or(port_free)
                && plinth_engines::mtp::maintenance_lock(&beta_model).is_ok()
        }, Duration::from_secs(20), "r4968207048 desktop cleanup").await;

        assert!(old_stopped_at_probe, "old alpha released process/port/lock before probing");
        assert!(early.is_err(), "desktop restart waits for the host operation held by the switch");
        assert!(alpha_not_started_at_probe, "no alpha2 starts while the switch holds the operation");
        let out = match restart_res {
            Ok(out) => out,
            Err(e) => panic!("desktop restart after concurrent switch must succeed and keep a live owner: {}", e.english()),
        };
        assert_eq!(out["state"], "running", "{out}");
        assert!(alpha2_published, "alpha2 is published");
        assert!(alpha2_gen > old_gen, "alpha2 is a fresh generation");
        assert_eq!(adopted, Some(alpha2_gen), "alpha2 owns adoption");
        assert!(host_running.as_ref().is_some_and(|(a, _)| a == "alpha"), "alpha2 owns host publication: {host_running:?}");
        assert_eq!(backend, alpha2_port, "gateway route owns alpha2");
        assert!(queue_open, "alpha2 queue is open");
        assert_eq!(http_status, 200, "HTTP serves alpha2: {http_body}");
        assert!(http_body.contains("answer from alpha"), "alpha2 answered: {http_body}");
    }

    /// Devin 0001: saving the same library with an equivalent spelling (Windows case / Unix symlink)
    /// must keep `ensure_host_inner` resolved-path aware. A desktop restart publishes and routes the
    /// replacement instead of starting it and then refusing the host as a busy swap (no backend/503).
    #[tokio::test(flavor = "current_thread")]
    async fn devin_0001_restart_with_equivalent_library_path_keeps_gateway_routed() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_start_rig(&t).await;
        let root = lib.root().to_path_buf();
        let equivalent = equivalent_library_root(&root);
        assert_ne!(format!("{}", equivalent.display()), format!("{}", root.display()), "the stored spelling differs from the host's raw root");
        assert_eq!(plinth_runtime::library::resolved_display(&equivalent), plinth_runtime::library::resolved_display(&root), "both spellings name the same library");
        let matched_a = match_instance_for(&root, "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts adopted");
        let runner_a = inst.registry.runner_handle("alpha").await.unwrap();
        let old_gen = runner_a.view().generation;
        let old_port = runner_a.view().port.unwrap();
        let old_pid = runner_a.view().pid.unwrap();
        let alpha_model = root.join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let gw_port = host.gateway.addr().port();
        let _ = (id_b, alpha_model.as_path());

        settings::set(&app, json!({"library_root": equivalent.to_string_lossy()})).await.expect("equivalent library path saved");
        assert_eq!(app.settings().active_library.as_deref(), Some(equivalent.as_path()));
        assert_eq!(host.library.root(), root.as_path(), "existing host still serves the same library");
        let restart_res = tokio::time::timeout(Duration::from_secs(30), crate::real::cmds::instances_restart_inner(&app, None, "alpha")).await.expect("restart joins");
        let alpha_now = inst.registry.get("alpha").await.unwrap();
        let new_gen = alpha_now.view.generation;
        let new_port = alpha_now.view.port;
        let new_pid = alpha_now.view.pid;
        let new_alive = new_pid.is_some_and(plinth_engines::job::process_alive);
        let host_running = host.running().map(|r| (r.alias.clone(), r.port));
        let backend = host.gateway.backend().map(|b| b.port);
        let adopted = host.adopted_run().map(|a| a.runner_generation);
        let (http_status, http_body) = v1_chat(gw_port, "alpha").await;

        let _ = crate::real::cmds::instances_stop_inner(&app, None, "alpha").await;
        let _ = host.stop().await;
        wait_until(|| {
            !plinth_engines::job::process_alive(old_pid)
                && port_free(old_port)
                && new_pid.is_none_or(|p| !plinth_engines::job::process_alive(p))
                && new_port.is_none_or(port_free)
                && plinth_engines::mtp::maintenance_lock(&alpha_model).is_ok()
        }, Duration::from_secs(20), "devin 0001 cleanup").await;

        let out = match restart_res {
            Ok(out) => out,
            Err(e) => panic!("restart with an equivalent library path must publish and route: {}", e.english()),
        };
        assert_eq!(out["state"], "running", "{out}");
        assert!(new_gen > old_gen, "restart produced a fresh generation");
        assert!(new_alive, "replacement process alive");
        assert_eq!(host_running.as_ref().map(|(a, _)| a.as_str()), Some("alpha"), "host publishes replacement");
        assert_eq!(backend, new_port, "gateway backend is replacement port");
        assert_eq!(adopted, Some(new_gen), "adoption is replacement generation");
        assert_eq!(http_status, 200, "HTTP serves replacement after restart: {http_body}");
        assert!(http_body.contains("answer from alpha"), "replacement answered: {http_body}");
    }
    /// #360/#316 persistent regression: a downloaded unpinned GGUF row is planned as `main` with its
    /// relative file label and exact-row marker, and `qeng::run` reopens that same approved file
    /// (a changed input is refused as `plan_input_changed`, not `qeng_model_missing` for `imported`).
    #[tokio::test]
    async fn plan_q4_to_qeng_run_keeps_the_downloaded_main_row_and_approval() {
        fn u32b(out: &mut Vec<u8>, v: u32) { out.extend(v.to_le_bytes()); }
        fn u64b(out: &mut Vec<u8>, v: u64) { out.extend(v.to_le_bytes()); }
        fn text(out: &mut Vec<u8>, v: &str) { u64b(out, v.len() as u64); out.extend(v.as_bytes()); }
        fn fixture(fill: u8) -> Vec<u8> {
            let mut b = b"GGUF".to_vec();
            u32b(&mut b, 3); u64b(&mut b, 1); u64b(&mut b, 9);
            text(&mut b, "general.architecture"); u32b(&mut b, 8); text(&mut b, "gemma4");
            text(&mut b, "general.name"); u32b(&mut b, 8); text(&mut b, "RPBizkit fixture");
            text(&mut b, "general.file_type"); u32b(&mut b, 4); u32b(&mut b, 17);
            for (key, value) in [
                ("gemma4.block_count", 2u32), ("gemma4.embedding_length", 64), ("gemma4.context_length", 4096),
                ("gemma4.attention.head_count", 2), ("gemma4.attention.head_count_kv", 1), ("gemma4.feed_forward_length", 128),
            ] {
                text(&mut b, key); u32b(&mut b, 4); u32b(&mut b, value);
            }
            text(&mut b, "blk.0.attn_q.weight"); u32b(&mut b, 2); u64b(&mut b, 64); u64b(&mut b, 64); u32b(&mut b, 8); u64b(&mut b, 0);
            b.extend(std::iter::repeat(fill).take(170_000));
            b
        }

        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let repo = "synthetic/RPBizkit-GGUF";
        let relative = "nested/RPBizkit-Gemma4-v2-26B-A4B.Q4_K_M.gguf";
        let main = root.join("models").join(repo).join("main");
        let model = main.join(relative);
        std::fs::create_dir_all(model.parent().unwrap()).unwrap();
        std::fs::write(&model, fixture(4)).unwrap();
        std::fs::write(main.join("nested").join("RPBizkit-Gemma4-v2-26B-A4B.Q6_K.gguf"), fixture(6)).unwrap();

        let state = Arc::new(App::for_test(&d.path().join("profile")));
        let tauri_app = tauri::Builder::default().any_thread().manage(state.clone())
            .build(tauri::generate_context!()).expect("an isolated Tauri handle");
        let handle = tauri_app.handle().clone();
        use tauri::Listener;
        let seen = Arc::new(Mutex::new(Vec::<Value>::new()));
        let sink = seen.clone();
        handle.listen("task://progress", move |event| {
            if let Ok(v) = serde_json::from_str::<Value>(event.payload()) { sink.lock().unwrap().push(v); }
        });

        let gpu = plinth_runtime::hardware::GpuInfo {
            name: "synthetic RTX 5070 Ti".into(), vendor: plinth_runtime::hardware::GpuVendor::Nvidia,
            integrated: false, virtual_display: false, vram_total_mib: Some(16_303), vram_free_mib: Some(16_000),
            driver_version: Some("621.40".into()), compute_capability: Some("12.0".into()),
            pci_bus_id: None, uuid: None, source: plinth_runtime::hardware::GpuSource::NvidiaSmi,
        };
        let hw = Arc::new(plinth_runtime::HardwareProfile {
            cpu: None, memory: Some(plinth_runtime::hardware::MemoryInfo { total_bytes: 32 << 30, free_bytes: 16 << 30 }),
            gpus: vec![gpu], cuda_driver_version: Some("13.1".into()), volumes: vec![], os: None,
            summary: Default::default(), notes: vec![], probe_ms: 0,
        });
        let req = PlanReq {
            repo: repo.into(), file: Some(relative.into()), engine: Some("polystrata".into()),
            library_root: Some(root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id: None,
            download_projector: false,
        };
        let pj = plan_q4(&state, &handle, &req, plinth_engines::EngineId::Polystrata, &hw, &root,
            "RPBizkit-Gemma4-v2-26B-A4B".into(), "Q4_K_M".into(), Value::Null).await.expect("plan_q4");
        let plan = state.plans.lock().unwrap().get(pj["id"].as_str().unwrap()).cloned().expect("stored plan");

        // The selected input changes after approval; the persistent run must reopen the planned row
        // and refuse the changed bytes, never look for the file under an invented `imported` folder.
        let changed = fixture(5);
        assert_eq!(std::fs::metadata(&model).unwrap().len(), changed.len() as u64);
        std::fs::write(&model, changed).unwrap();
        let ctl = Arc::new(TaskCtl::default());
        qeng::run(state.clone(), handle.clone(), "task-316".into(), plan.clone(), "prepare_only".into(), ctl).await;
        let events = seen.lock().unwrap().clone();
        let errors: Vec<&Value> = events.iter().filter(|e| e["step"] == "check" && e["state"] == "error").collect();
        assert_eq!(errors.len(), 1, "check events: {events:?}");
        assert_eq!(errors[0]["error"]["code"], "plan_input_changed", "approved input must be held on the reopened row: {events:?}");
        assert_eq!(plan.revision, "main", "the persisted plan keeps the downloaded row folder, not `imported`: {pj}");
        assert_eq!(plan.file_label, relative, "the persisted plan keeps the row-relative file name: {pj}");
        assert_eq!(plan.json["source_exact_row"], json!(true), "the run must opt into exact-row lookup: {pj}");
        assert_eq!(plan.json["file"], json!(relative), "{pj}");
        assert_eq!(pj["file"], json!(relative), "{pj}");
    }

    /// #364: an unpinned downloaded row selected by its exact library file id must plan that row's own
    /// file (v2 here), never the main-first folder, and a stale/unknown id is refused rather than
    /// substituted with another row. The persisted plan names the selected folder and relative file.
    #[tokio::test]
    async fn plan_q4_prepares_the_exact_selected_library_row_and_refuses_a_missing_one() {
        fn u32b(out: &mut Vec<u8>, v: u32) { out.extend(v.to_le_bytes()); }
        fn u64b(out: &mut Vec<u8>, v: u64) { out.extend(v.to_le_bytes()); }
        fn text(out: &mut Vec<u8>, v: &str) { u64b(out, v.len() as u64); out.extend(v.as_bytes()); }
        fn fixture(fill: u8) -> Vec<u8> {
            let mut b = b"GGUF".to_vec();
            u32b(&mut b, 3); u64b(&mut b, 1); u64b(&mut b, 9);
            text(&mut b, "general.architecture"); u32b(&mut b, 8); text(&mut b, "gemma4");
            text(&mut b, "general.name"); u32b(&mut b, 8); text(&mut b, "RPBizkit fixture");
            text(&mut b, "general.file_type"); u32b(&mut b, 4); u32b(&mut b, 17);
            for (key, value) in [
                ("gemma4.block_count", 2u32), ("gemma4.embedding_length", 64), ("gemma4.context_length", 4096),
                ("gemma4.attention.head_count", 2), ("gemma4.attention.head_count_kv", 1), ("gemma4.feed_forward_length", 128),
            ] {
                text(&mut b, key); u32b(&mut b, 4); u32b(&mut b, value);
            }
            text(&mut b, "blk.0.attn_q.weight"); u32b(&mut b, 2); u64b(&mut b, 64); u64b(&mut b, 64); u32b(&mut b, 8); u64b(&mut b, 0);
            b.extend(std::iter::repeat(fill).take(170_000));
            b
        }
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let repo = "synthetic/RPBizkit-GGUF";
        let relative = "nested/RPBizkit-Gemma4-v2-26B-A4B.Q4_K_M.gguf";
        for (folder, fill) in [("main", 4u8), ("v2", 2u8)] {
            let path = root.join("models").join(repo).join(folder).join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, fixture(fill)).unwrap();
        }
        let state = Arc::new(App::for_test(&d.path().join("profile")));
        let tauri_app = tauri::Builder::default().any_thread().manage(state.clone())
            .build(tauri::generate_context!()).expect("an isolated Tauri handle");
        let handle = tauri_app.handle().clone();
        let gpu = plinth_runtime::hardware::GpuInfo {
            name: "synthetic RTX 5070 Ti".into(), vendor: plinth_runtime::hardware::GpuVendor::Nvidia,
            integrated: false, virtual_display: false, vram_total_mib: Some(16_303), vram_free_mib: Some(16_000),
            driver_version: Some("621.40".into()), compute_capability: Some("12.0".into()),
            pci_bus_id: None, uuid: None, source: plinth_runtime::hardware::GpuSource::NvidiaSmi,
        };
        let hw = Arc::new(plinth_runtime::HardwareProfile {
            cpu: None, memory: Some(plinth_runtime::hardware::MemoryInfo { total_bytes: 32 << 30, free_bytes: 16 << 30 }),
            gpus: vec![gpu], cuda_driver_version: Some("13.1".into()), volumes: vec![], os: None,
            summary: Default::default(), notes: vec![], probe_ms: 0,
        });
        let v2_id = format!("{repo}/v2/{relative}");
        let req = PlanReq {
            repo: repo.into(), file: Some(relative.into()), engine: Some("polystrata".into()),
            library_root: Some(root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id: Some(v2_id.clone()),
            download_projector: false,
        };
        let pj = plan_q4(&state, &handle, &req, plinth_engines::EngineId::Polystrata, &hw, &root,
            "RPBizkit-Gemma4-v2-26B-A4B".into(), "Q4_K_M".into(), Value::Null).await.expect("plan_q4 v2");
        let plan = state.plans.lock().unwrap().get(pj["id"].as_str().unwrap()).cloned().expect("stored plan");
        assert_eq!(plan.revision, "v2", "the selected v2 row is planned, not main: {pj}");
        assert_eq!(plan.file_label, relative);
        assert_eq!(pj["source_exact_row"], json!(true));
        assert_eq!(pj["library_id"], json!(v2_id), "{pj}");
        let missing = PlanReq { library_id: Some(format!("{repo}/gone/{relative}")), ..req };
        let err = plan_q4(&state, &handle, &missing, plinth_engines::EngineId::Polystrata, &hw, &root,
            "RPBizkit-Gemma4-v2-26B-A4B".into(), "Q4_K_M".into(), Value::Null).await
            .expect_err("a gone exact row must not fall back to another folder");
        assert!(err.contains("plan_needs_files"), "a gone row is refused by name: {err}");
    }


    /// These public-plan fixtures speak to a fake Hub on loopback; keep inherited proxies out, as the
    /// native Hub tests do, so the runner's proxy cannot decide whether 127.0.0.1 is reachable.
    fn loopback_isolated(test: &str) -> bool {
        const CHILD: &str = "PLINTH_TEST_PREPARE_PLAN_LOOPBACK_CHILD";
        const PROXY_VARS: [&str; 6] = ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"];
        const NO_PROXY_VARS: [&str; 2] = ["NO_PROXY", "no_proxy"];
        if std::env::var_os(CHILD).is_some() {
            return true;
        }
        let name = format!("real::prepare::tests::{test}");
        let synthetic_proxy = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a free loopback port");
            format!("http://{}", listener.local_addr().unwrap())
        };
        for case in ["no proxy", "synthetic loopback proxy"] {
            let mut command = std::process::Command::new(std::env::current_exe().expect("the test binary has a path"));
            command.arg(&name).arg("--exact").arg("--test-threads=1").arg("--nocapture").env(CHILD, case);
            for name in PROXY_VARS {
                command.env_remove(name);
            }
            for name in NO_PROXY_VARS {
                command.env_remove(name);
            }
            command.env("NO_PROXY", "127.0.0.1,localhost").env("no_proxy", "127.0.0.1,localhost");
            if case.contains("synthetic") {
                for name in PROXY_VARS {
                    command.env(name, &synthetic_proxy);
                }
            }
            let output = command.output().unwrap_or_else(|e| panic!("could not run {name} with {case}: {e}"));
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && stdout.contains("running 1 test") && stdout.contains("1 passed; 0 failed"),
                "{name} failed with {case} ({:?})\nstdout:\n{stdout}\nstderr:\n{}", output.status, String::from_utf8_lossy(&output.stderr));
        }
        false
    }

    async fn plan_fake_hub(commit: &str, file: &str, bytes: Vec<u8>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        let bytes = Arc::new(bytes);
        let commit = commit.to_string();
        let file = file.to_string();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let bytes = bytes.clone();
                let commit = commit.clone();
                let file = file.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut chunk = [0; 4096];
                    while !request.ends_with(b"\r\n\r\n") {
                        let Ok(n) = socket.read(&mut chunk).await else { return };
                        if n == 0 { return; }
                        request.extend_from_slice(&chunk[..n]);
                    }
                    let request = String::from_utf8_lossy(&request);
                    let path = request.split_whitespace().nth(1).unwrap_or("");
                    let mut status = "200 OK";
                    let mut range_header = String::new();
                    let data = if path.starts_with("/api/models/") && path.contains("/tree/") {
                        let tree = vec![json!({
                            "type": "file", "path": file, "size": bytes.len(),
                            "lfs": {"oid": plinth_core::hash::sha256_bytes(&bytes), "size": bytes.len()},
                        })];
                        serde_json::to_vec(&tree).unwrap()
                    } else if path.starts_with("/api/models/") && !path.contains("/tree/") {
                        json!({"sha": commit}).to_string().into_bytes()
                    } else if path.contains("/resolve/") && path.ends_with(&format!("/{file}")) {
                        let body = bytes.as_ref().clone();
                        if let Some(range) = request.lines().find_map(|l| l.strip_prefix("range: bytes=")) {
                            let (start, end) = range.trim().split_once('-').unwrap();
                            let start = start.parse::<usize>().unwrap();
                            let end = end.parse::<usize>().unwrap_or(body.len() - 1).min(body.len() - 1);
                            status = "206 Partial Content";
                            range_header = format!("Content-Range: bytes {start}-{end}/{}\r\n", body.len());
                            body[start..=end].to_vec()
                        } else {
                            body
                        }
                    } else {
                        status = "404 Not Found";
                        Vec::new()
                    };
                    let header = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n{range_header}Connection: close\r\n\r\n", data.len());
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(&data).await;
                });
            }
        });
        url
    }

    fn plan_model_bytes() -> Vec<u8> {
        use plinth_hub::gguf::builder::{GgufBuilder, V};
        GgufBuilder::new()
            .kv("general.architecture", V::Str("llama".into()))
            .kv("llama.block_count", V::U32(2))
            .tensor("blk.0.attn_q.weight", &[4, 4], 0)
            .build(64)
    }

    fn plan_ple_bytes(fill: u8) -> Vec<u8> {
        use plinth_engines::qwen4::PLE_TENSOR;
        use plinth_hub::gguf::builder::GgufBuilder;
        let need = (32 / 32 * 34 * 4) as usize;
        let mut b = GgufBuilder::new().tensor(PLE_TENSOR, &[32, 4], 8).build(0);
        b.extend(vec![fill; need]);
        b
    }

    fn plan_fake_strata(root: &Path) {
        let build = root.join("engines/strata/0.1.74-cuda13");
        std::fs::create_dir_all(&build).unwrap();
        std::fs::write(build.join("strata-q4-lite.exe"), b"exe").unwrap();
        let tag = root.file_name().unwrap().to_string_lossy().into_owned();
        let ctl = root.parent().unwrap().join(format!("ctl-plan-{tag}"));
        std::fs::create_dir_all(ctl.join("tools")).unwrap();
        std::fs::create_dir_all(ctl.join("serve")).unwrap();
        for t in ["strata_tokenizer.py", "qwen4_split_gguf.py", "iq_pack.py", "make_profile.py"] {
            std::fs::write(ctl.join("tools").join(t), format!("# {t}")).unwrap();
        }
        std::fs::write(ctl.join("serve").join("server.py"), "# strata").unwrap();
        let py = root.parent().unwrap().join(format!("py-plan-{tag}.exe"));
        std::fs::write(&py, b"stub").unwrap();
        std::fs::write(
            build.join("engine.json"),
            json!({
                "engine": "strata", "version": "0.1.74", "backend": "cuda13", "commit": null, "mode": "downloaded",
                "server_exe": "strata-q4-lite.exe", "bin_dir": "",
                "components": {"python": py.to_string_lossy(), "control_dir": ctl.to_string_lossy()},
                "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
            }).to_string(),
        ).unwrap();
        std::fs::write(build.join("derived-identity.json"), json!({"control_version": "strata-control 0.1.74"}).to_string()).unwrap();
    }

    #[tokio::test]
    async fn public_plan_keeps_explicit_download_row_over_matching_import_and_prefers_import_when_unspecified() {
        let test = "public_plan_keeps_explicit_download_row_over_matching_import_and_prefers_import_when_unspecified";
        if !loopback_isolated(test) {
            return;
        }
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let repo = "synthetic/Plan-GGUF";
        let file = "model-Q4_K_M.gguf";
        let bytes = plan_model_bytes();
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let url = plan_fake_hub(commit, file, bytes.clone()).await;
        plan_fake_strata(&root);
        let download = root.join("models").join(repo).join("main");
        let download_file = download.join(file);
        std::fs::create_dir_all(&download).unwrap();
        std::fs::write(&download_file, &bytes).unwrap();
        let download_id = format!("{repo}/main/{file}");
        let download_ple = download.join("PLE-Download.gguf");
        std::fs::write(&download_ple, plan_ple_bytes(1)).unwrap();
        let import_dir = root.join("models/local/Plan-Import/imported");
        std::fs::create_dir_all(&import_dir).unwrap();
        let import_file = import_dir.join(file);
        std::fs::write(&import_file, &bytes).unwrap();
        let import_id = format!("local/Plan-Import/imported/{file}");
        let import_ple = import_dir.join("PLE-Import.gguf");
        std::fs::write(&import_ple, plan_ple_bytes(2)).unwrap();
        let englib = plinth_engines::Library::new(&root);
        let store = plinth_engines::modelmeta::ModelStore::new(&englib);
        store.set_ple_gguf(&download_id, Some(&format!("{repo}/main/PLE-Download.gguf"))).unwrap();
        store.set_ple_gguf(&import_id, Some("local/Plan-Import/imported/PLE-Import.gguf")).unwrap();
        let mut dp = plinth_engines::modelmeta::LaunchProfile::new("Download profile");
        dp.engine = plinth_engines::EngineId::Strata;
        dp.context = Some(8192);
        store.save_profile(&download_id, dp).unwrap();
        store.set_default_profile(&download_id, Some("Download profile")).unwrap();
        let mut ip = plinth_engines::modelmeta::LaunchProfile::new("Import profile");
        ip.engine = plinth_engines::EngineId::Strata;
        ip.context = Some(4096);
        store.save_profile(&import_id, ip).unwrap();
        store.set_default_profile(&import_id, Some("Import profile")).unwrap();

        let state = Arc::new(App::for_test(&d.path().join("profile")));
        state.settings.lock().unwrap().active_library = Some(root.clone());
        state.settings.lock().unwrap().endpoints = vec![url];
        let tauri_app = tauri::Builder::default().any_thread().manage(state.clone())
            .build(tauri::generate_context!()).expect("an isolated Tauri handle");
        let handle = tauri_app.handle().clone();

        let make_req = |library_id: Option<String>| PlanReq {
            repo: repo.into(), file: Some(file.into()), engine: Some("strata".into()),
            library_root: Some(root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id,
            download_projector: false,
        };
        let pj = plan(&state, &handle, make_req(Some(download_id.clone()))).await.expect("the explicit download row plans without matching_import substitution");
        assert_eq!(pj["repo"], json!(repo), "the download row is kept: {pj}");
        assert_eq!(pj["library_id"], json!(download_id), "{pj}");
        assert!(pj["preferred_local"].is_null(), "no preferred_local substitution: {pj}");
        let selected_ple = pj["q4"]["ple_table"].as_str().unwrap_or_default();
        assert_eq!(std::fs::canonicalize(selected_ple).ok(), download_ple.canonicalize().ok(), "the download row's PLE is used: {pj}");
        let steps = pj["q4"]["steps_detail"].as_array().unwrap().iter().map(|s| s.as_str().unwrap_or_default()).collect::<Vec<_>>().join("\n");
        assert!(steps.contains("PLE-Download.gguf") && !steps.contains("PLE-Import.gguf"), "the download row's saved config is used, not the import's: {steps}");
        let stored = state.plans.lock().unwrap().get(pj["id"].as_str().unwrap()).cloned().expect("stored plan");
        assert_eq!(stored.revision, "main");
        assert_eq!(stored.file_label, file);

        // An unspecified selection keeps the existing local-reuse preference.
        let chosen = plan(&state, &handle, make_req(None)).await.expect("an unspecified selection still prefers the matching import");
        assert_eq!(chosen["repo"], json!("local/Plan-Import"), "{chosen}");
        assert_eq!(chosen["preferred_local"], json!("local/Plan-Import"), "{chosen}");
        assert_eq!(chosen["hub_repo"], json!(repo), "{chosen}");
        assert_eq!(std::fs::canonicalize(chosen["q4"]["ple_table"].as_str().unwrap_or_default()).ok(), import_ple.canonicalize().ok(), "the preferred import's PLE is used: {chosen}");

        // Deleting the explicitly named row must refuse, never fall back to the still-present matching import.
        std::fs::remove_dir_all(root.join("models").join(repo)).unwrap();
        let err = plan(&state, &handle, make_req(Some(download_id.clone()))).await.expect_err("a deleted explicit row must be refused");
        assert!(err.contains("plan_needs_files"), "the deleted row is refused by name: {err}");
    }

    struct PlanCrossVolume;
    impl plinth_core::cas::Linker for PlanCrossVolume {
        fn hard_link(&self, _: &Path, _: &Path) -> std::io::Result<()> {
            #[cfg(windows)]
            let code = 17;
            #[cfg(not(windows))]
            let code = 18;
            Err(std::io::Error::from_raw_os_error(code))
        }
    }

    fn plan_split_part(no: u32, count: u32, fill: u8) -> Vec<u8> {
        use plinth_hub::gguf::builder::{GgufBuilder, V};
        let mut b = GgufBuilder::new()
            .kv("general.architecture", V::Str("llama".into()))
            .kv("llama.block_count", V::U32(2))
            .tensor(&format!("blk.{no}.attn_q.weight"), &[4, 4], 0)
            .build(64);
        if let Some(last) = b.last_mut() { *last ^= fill; }
        b
    }

    async fn plan_mixed_renamed(tag: &str, first: &str, last: &str) -> Result<Value, String> {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let src = d.path().join("elsewhere").join(format!("SplitPlan-{tag}"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join(first), plan_split_part(0, 2, 1)).unwrap();
        std::fs::write(src.join(last), plan_split_part(1, 2, 2)).unwrap();
        let lib = plinth_runtime::Library::open(&root).unwrap();
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(PlanCrossVolume)).unwrap();
        let original = lib.import_folder_with(cas, &src, &plinth_runtime::progress::NullSink).unwrap();
        std::fs::copy(src.join(first), original.model_dir.join(first)).unwrap();
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(PlanCrossVolume)).unwrap();
        let mixed = lib.import_folder_with(cas, &src, &plinth_runtime::progress::NullSink).unwrap();
        let state = Arc::new(App::for_test(&d.path().join("profile")));
        state.settings.lock().unwrap().active_library = Some(root.clone());
        let tauri_app = tauri::Builder::default().any_thread().manage(state.clone())
            .build(tauri::generate_context!()).expect("an isolated Tauri handle");
        let handle = tauri_app.handle().clone();
        let row_id = format!("{}/imported/{first}", mixed.manifest_id);
        let req = PlanReq {
            repo: mixed.manifest_id, file: Some(first.into()), engine: Some("strata".into()),
            library_root: Some(root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id: Some(row_id.clone()),
            download_projector: false,
        };
        let pj = plan(&state, &handle, req).await?;
        assert_eq!(pj["library_id"], json!(row_id), "{pj}");
        assert_eq!(pj["source_exact_row"], json!(true), "{pj}");
        assert!(pj["q4"]["inputs"]["hashed"].as_bool().unwrap_or(false), "the mixed renamed set is content-approved: {pj}");
        let stored = state.plans.lock().unwrap().get(pj["id"].as_str().unwrap()).cloned().expect("stored plan");
        assert_eq!(stored.revision, "imported");
        assert_eq!(stored.file_label, first);
        // Keep the fixture directory path alive in the error string for debugging.
        Ok(pj)
    }

    #[tokio::test]
    async fn public_plan_prepares_mixed_imports_with_renamed_first_and_later_shards() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        plan_mixed_renamed("first", "m-00001-of-00002-2.gguf", "m-00002-of-00002.gguf").await
            .unwrap_or_else(|e| panic!("the public Prepare entrypoint opens a mixed import with a renamed first shard: {e}"));
        plan_mixed_renamed("later", "m-00001-of-00002.gguf", "m-00002-of-00002-2.gguf").await
            .unwrap_or_else(|e| panic!("the public Prepare entrypoint opens a mixed import with a renamed later shard: {e}"));
    }

    /// #364 severe 3: llama.cpp's public plan must resolve an explicit library row (v2) by its exact id instead of
    /// planning Hub main; the same selection must agree across Launch Parameters, Start, auto-load, and deletion must
    /// refuse rather than fall back to main, a matching import, or the Hub.
    #[tokio::test]
    async fn public_plan_llama_cpp_uses_exact_library_row_and_surfaces_agree() {
        let test = "public_plan_llama_cpp_uses_exact_library_row_and_surfaces_agree";
        if !loopback_isolated(test) {
            return;
        }
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let repo = "synthetic/Llama-Row-GGUF";
        let file = "model-Q4_K_M.gguf";
        let main_bytes = plan_model_bytes();
        let mut v2_bytes = main_bytes.clone();
        *v2_bytes.last_mut().unwrap() ^= 0x5a;
        let main_dir = root.join("models").join(repo).join("main");
        let v2_dir = root.join("models").join(repo).join("v2");
        std::fs::create_dir_all(&main_dir).unwrap();
        std::fs::create_dir_all(&v2_dir).unwrap();
        std::fs::write(main_dir.join(file), &main_bytes).unwrap();
        std::fs::write(v2_dir.join(file), &v2_bytes).unwrap();
        // Same bytes as the Hub main row also exist in an import: an explicit v2 row (or its deletion) must never use it.
        let import_dir = root.join("models/local/Llama-Import/imported");
        std::fs::create_dir_all(&import_dir).unwrap();
        std::fs::write(import_dir.join(file), &main_bytes).unwrap();
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let url = plan_fake_hub(commit, file, main_bytes.clone()).await;
        let main_id = format!("{repo}/main/{file}");
        let v2_id = format!("{repo}/v2/{file}");
        let englib = plinth_engines::Library::new(&root);
        // Launch Parameters config is keyed by the exact library id: v2 has 8192, main has 4096.
        let params = d.path().join("params");
        for (id, ctx) in [(&main_id, 4096u32), (&v2_id, 8192u32)] {
            let mut f = plinth_engines::launchfile::LaunchFile::new(id, plinth_engines::EngineId::LlamaCpp);
            f.context = Some(ctx);
            plinth_engines::launchfile::LaunchFiles::new(&params).write(id, &f, None, false).unwrap();
        }
        assert_eq!(plinth_engines::modelmeta::resolve_launch_with_params(&englib, &v2_id, None, false, Some(&params)).unwrap().options.context, Some(8192));
        assert_eq!(plinth_engines::modelmeta::resolve_launch_with_params(&englib, &main_id, None, false, Some(&params)).unwrap().options.context, Some(4096));

        let state = Arc::new(App::for_test(&d.path().join("profile")));
        state.settings.lock().unwrap().active_library = Some(root.clone());
        state.settings.lock().unwrap().endpoints = vec![url];
        let tauri_app = tauri::Builder::default().any_thread().manage(state.clone())
            .build(tauri::generate_context!()).expect("an isolated Tauri handle");
        let handle = tauri_app.handle().clone();
        let req = |library_id: Option<String>| PlanReq {
            repo: repo.into(), file: Some(file.into()), engine: Some("llama_cpp".into()),
            library_root: Some(root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id,
            download_projector: false,
        };
        let pj = plan(&state, &handle, req(Some(v2_id.clone()))).await
            .unwrap_or_else(|e| panic!("an explicit llama.cpp library row plans locally: {e}"));
        let stored = state.plans.lock().unwrap().get(pj["id"].as_str().unwrap()).cloned().expect("stored plan");
        assert_eq!(pj["library_id"], json!(v2_id), "the exact row is kept: {pj}");
        assert_eq!(pj["source_exact_row"], json!(true), "the plan opts into exact-row lookup: {pj}");
        assert!(pj["preferred_local"].is_null(), "no import substitution: {pj}");
        assert_eq!(stored.revision, "v2", "the planned row is v2, never Hub main: {pj}");
        assert_eq!(stored.file_label, file);
        assert_eq!(stored.engine, "llama_cpp");
        assert_eq!(pj["revision"], json!("v2"), "the plan reports the selected row's revision: {pj}");
        assert_eq!(pj["downloads"][0]["reuse"], json!(true), "the selected row's file is local reuse: {pj}");
        assert_eq!(pj["download_gb"], json!(0.0), "no Hub download for the existing row: {pj}");
        // Actual path and saved config agree with the selected row on the other surfaces.
        let v2_path = v2_dir.join(file);
        assert_eq!(resolve_exact_plan_row(&root, repo, &stored.file_label, &v2_id), Some((file.to_string(), v2_id.clone())), "Prepare's start resolves the selected v2 row freshly");
        assert_eq!(crate::real::library::resolve_choice(&root, repo, None, file, Some(&v2_id)).1, Some(v2_path.clone()));
        assert_eq!(crate::real::engine::launch_model_id(&root, &v2_path, None, Some(&v2_id)).as_deref(), Some(v2_id.as_str()));
        assert!(crate::real::lifecycle::auto_load_choice_present(&root, repo, None, file, Some(&v2_id), "llama_cpp"));
        assert!(crate::real::library::listed_probe(&state, repo, None, Some(file), &v2_id).await.is_ok(), "Launch Parameters' exact-row probe reads v2");

        // Deleting the explicitly named v2 row refuses everywhere; main, the import, and the fake Hub are never substituted.
        std::fs::remove_dir_all(&v2_dir).unwrap();
        let err = plan(&state, &handle, req(Some(v2_id.clone()))).await.expect_err("a deleted explicit llama.cpp row must be refused");
        assert!(err.contains("plan_needs_files"), "the deleted row refusal is explicit: {err}");
        assert_eq!(resolve_exact_plan_row(&root, repo, file, &v2_id), None, "Prepare's start refuses the deleted v2 row");
        assert_eq!(crate::real::library::resolve_choice(&root, repo, None, file, Some(&v2_id)).1, None, "Start refuses the deleted exact row");
        assert!(!crate::real::lifecycle::auto_load_choice_present(&root, repo, None, file, Some(&v2_id), "llama_cpp"), "auto-load skips the deleted row");
        assert!(crate::real::library::listed_probe(&state, repo, None, Some(file), &v2_id).await.is_err(), "Launch Parameters refuses the deleted row");
    }

    fn exact_llama_handle(state: &Arc<App>) -> tauri::AppHandle {
        tauri::Builder::default().any_thread().manage(state.clone())
            .build(tauri::generate_context!()).expect("an isolated Tauri handle").handle().clone()
    }

    fn arch_gguf_bytes(arch: &str, name: &str) -> Vec<u8> {
        use plinth_hub::gguf::builder::{GgufBuilder, V};
        GgufBuilder::new()
            .kv("general.architecture", V::Str(arch.into()))
            .kv("general.name", V::Str(name.into()))
            .kv(&format!("{arch}.block_count"), V::U32(2))
            .kv(&format!("{arch}.embedding_length"), V::U32(64))
            .kv(&format!("{arch}.context_length"), V::U32(4096))
            .kv(&format!("{arch}.attention.head_count"), V::U32(2))
            .kv(&format!("{arch}.attention.head_count_kv"), V::U32(1))
            .kv(&format!("{arch}.feed_forward_length"), V::U32(128))
            .tensor("blk.0.attn_q.weight", &[4, 4], 0)
            .build(64)
    }

    fn huge_kv_gguf_bytes() -> Vec<u8> {
        use plinth_hub::gguf::builder::{GgufBuilder, V};
        GgufBuilder::new()
            .kv("general.architecture", V::Str("llama".into()))
            .kv("general.name", V::Str("Huge KV fixture".into()))
            .kv("llama.block_count", V::U32(2000))
            .kv("llama.embedding_length", V::U32(32768))
            .kv("llama.context_length", V::U32(262144))
            .kv("llama.attention.head_count", V::U32(128))
            .kv("llama.attention.head_count_kv", V::U32(128))
            .kv("llama.attention.key_length", V::U32(512))
            .kv("llama.feed_forward_length", V::U32(32768))
            .tensor("blk.0.attn_q.weight", &[4, 4], 0)
            .build(64)
    }

    fn cached_probe_with_mmproj(repo: &str, rev: &str, name: &str, size: u64, sha: &str) -> plinth_hub::ProbeReport {
        plinth_hub::ProbeReport {
            schema: 1, label: "estimate", repo: repo.into(), revision: rev.into(),
            source: plinth_hub::RepoSource::HuggingFace, resolved_sha: None,
            endpoint: "http://127.0.0.1:9".into(), kind: plinth_hub::probe::RepoKind::Gguf,
            info: Default::default(), file_count: 2, total_bytes: size, model: None, variants: vec![],
            recommended_variant: None, recommendation: None, compat: vec![],
            mmproj: vec![plinth_hub::repo::GgufGroup {
                id: name.trim_end_matches(".gguf").trim_end_matches(".GGUF").into(),
                kind: plinth_hub::repo::GgufKind::Mmproj, quant: None,
                files: vec![plinth_hub::repo::RepoFile { path: name.into(), size, sha256: Some(sha.into()) }],
                total_bytes: size, shards_expected: 1, complete: true,
            }],
            other_gguf: vec![], native_packs: vec![], repo_files: vec![], safetensors: None,
            config_files: Default::default(), header: None, hardware: plinth_hub::Hardware::new(16.0, 32.0),
            llama_cpp_tag: "b12971".into(), usage: Default::default(), notes: vec![], plan_at: None,
            shape: None, profile: None,
        }
    }

    fn cached_probe_with_mmproj_at(repo: &str, rev: &str, name: &str, size: u64, sha: &str, source: plinth_hub::RepoSource, endpoint: &str) -> plinth_hub::ProbeReport {
        let mut r = cached_probe_with_mmproj(repo, rev, name, size, sha);
        r.source = source;
        r.endpoint = endpoint.to_string();
        r
    }

    fn projector_fake_llama_build(root: &Path) {
        let dir = root.join("engines/llama_cpp/b12971-cpu");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(plinth_engines::llama_cpp::builds::server_exe_name()), b"exe").unwrap();
        std::fs::write(dir.join("engine.json"), json!({
            "engine": "llama_cpp", "version": "b12971", "backend": "cpu", "commit": null,
            "mode": "hardlinked", "external_dir": null, "imported_from": null,
            "created_at": "2026-01-01T00:00:00.000Z"
        }).to_string()).unwrap();
    }

    async fn projector_fake_server(bytes: Vec<u8>, expected_suffix: String, hits: Arc<Mutex<Vec<String>>>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        let bytes = Arc::new(bytes);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let bytes = bytes.clone();
                let expected = expected_suffix.clone();
                let hits = hits.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut chunk = [0u8; 4096];
                    while !request.ends_with(b"\r\n\r\n") {
                        let Ok(n) = socket.read(&mut chunk).await else { return };
                        if n == 0 || request.len() > 65536 { return; }
                        request.extend_from_slice(&chunk[..n]);
                    }
                    let text = String::from_utf8_lossy(&request);
                    let path = text.split_whitespace().nth(1).unwrap_or("").to_string();
                    let method = text.split_whitespace().next().unwrap_or("GET");
                    hits.lock().unwrap().push(format!("{method} {path}"));
                    if !path.ends_with(&expected) {
                        let body = b"not found";
                        let _ = socket.write_all(format!("HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await;
                        let _ = socket.write_all(body).await;
                        return;
                    }
                    if method == "HEAD" {
                        let _ = socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n", bytes.len()).as_bytes()).await;
                        return;
                    }
                    let lower = text.to_ascii_lowercase();
                    let range = lower.lines().find_map(|l| l.strip_prefix("range: bytes="));
                    let (status, reason, body, extra) = if let Some(r) = range {
                        let (start_s, end_s) = r.trim().split_once('-').unwrap_or((r.trim(), ""));
                        let start = start_s.parse::<usize>().unwrap_or(0);
                        let end = if end_s.is_empty() { bytes.len().saturating_sub(1) } else { end_s.parse::<usize>().unwrap_or(bytes.len().saturating_sub(1)).min(bytes.len().saturating_sub(1)) };
                        if start >= bytes.len() {
                            (416, "Range Not Satisfiable", Vec::new(), format!("Content-Range: bytes */{}\r\n", bytes.len()))
                        } else {
                            (206, "Partial Content", bytes[start..=end].to_vec(), format!("Content-Range: bytes {start}-{end}/{}\r\nAccept-Ranges: bytes\r\n", bytes.len()))
                        }
                    } else {
                        (200, "OK", bytes.as_ref().clone(), "Accept-Ranges: bytes\r\n".to_string())
                    };
                    let _ = socket.write_all(format!("HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n", body.len()).as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });
        url
    }

    /// Devin #364 severe 1: an exact-row llama.cpp plan must never mark a split with a missing piece as ready.
    /// Ordinary missing pieces give the actionable shard_missing recovery (including renamed copies).
    #[tokio::test]
    async fn exact_llama_cpp_incomplete_split_refuses_with_actionable_recovery_and_no_ready_plan() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let state = Arc::new(App::for_test(&d.path().join("profile")));
        state.settings.lock().unwrap().active_library = Some(root.clone());
        let handle = exact_llama_handle(&state);

        let repo = "synthetic/Incomplete-Split-GGUF";
        let first = "model-00001-of-00002.gguf";
        let first_bytes = plan_split_part(0, 2, 1);
        let dir = root.join("models").join(repo).join("main");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(first), &first_bytes).unwrap();
        let req = PlanReq {
            repo: repo.into(), file: Some(first.into()), engine: Some("llama_cpp".into()),
            library_root: Some(root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id: Some(format!("{repo}/main/{first}")),
            download_projector: false,
        };
        let err = plan(&state, &handle, req).await.expect_err("an incomplete split must not be ready");
        assert!(err.contains("\"shard_missing\""), "ordinary missing shard keeps the actionable code: {err}");
        assert!(err.contains("model-00002-of-00002.gguf"), "the missing shard is named: {err}");
        assert!(err.contains("\"expected\":2"), "the split count is carried: {err}");
        assert!(state.plans.lock().unwrap().is_empty(), "no ready plan is stored for an incomplete split");
        assert_eq!(resolve_exact_plan_row(&root, repo, first, &format!("{repo}/main/{first}")), None, "Start refuses the same incomplete row");
        assert_eq!(std::fs::read(dir.join(first)).unwrap(), first_bytes, "the selected row's file is untouched");
        let listed: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        assert_eq!(listed, vec![first.to_string()], "planning creates, renames and deletes nothing in the row");

        let repo2 = "synthetic/Ambiguous-Renamed-GGUF";
        let first2 = "model-00001-of-00002.gguf";
        let dir2 = root.join("models").join(repo2).join("main");
        std::fs::create_dir_all(&dir2).unwrap();
        std::fs::write(dir2.join(first2), &plan_split_part(0, 2, 1)).unwrap();
        std::fs::write(dir2.join("model-00002-of-00002-2.gguf"), &plan_split_part(1, 2, 2)).unwrap();
        std::fs::write(dir2.join("model-00002-of-00002-3.gguf"), &plan_split_part(1, 2, 3)).unwrap();
        let req2 = PlanReq {
            repo: repo2.into(), file: Some(first2.into()), engine: Some("llama_cpp".into()),
            library_root: Some(root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id: Some(format!("{repo2}/main/{first2}")),
            download_projector: false,
        };
        let err = plan(&state, &handle, req2).await.expect_err("ambiguous renamed copies must not be ready");
        assert!(err.contains("\"shard_missing\"") && err.contains("model-00002-of-00002-2.gguf"), "the renamed candidates are actionable: {err}");
        assert!(state.plans.lock().unwrap().is_empty(), "no plan was stored for the ambiguous split");
        assert!(dir2.join("model-00002-of-00002-2.gguf").is_file() && dir2.join("model-00002-of-00002-3.gguf").is_file(), "the refusal never deletes or renames files");
    }

    /// Codex r4966584078: the exact llama.cpp plan judges compatibility from the selected row's own GGUF metadata and
    /// hardware. Structurally impossible kinds are blocked; an insufficient estimate or unverified warning may still try;
    /// file names are never a ban list and neither another folder nor Hub main replaces the selected revision.
    #[tokio::test]
    async fn exact_llama_cpp_compat_uses_selected_row_metadata_and_keeps_attemptable_estimates() {
        let _budget = crate::real::qeng::budget_env::BudgetEnv::unset();
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let repo = "synthetic/Compat-Row-GGUF";
        let main_file = "llama-name.gguf";
        let v2_file = "eagle3-name.gguf";
        let huge_file = "huge-context.gguf";
        let unknown_file = "unknown-arch.gguf";
        let main_dir = root.join("models").join(repo).join("main");
        let v2_dir = root.join("models").join(repo).join("v2");
        let huge_dir = root.join("models").join(repo).join("huge");
        let unknown_dir = root.join("models").join(repo).join("unknown");
        for p in [&main_dir, &v2_dir, &huge_dir, &unknown_dir] { std::fs::create_dir_all(p).unwrap(); }
        let main_bytes = arch_gguf_bytes("eagle3", "draft head");
        let v2_bytes = arch_gguf_bytes("llama", "chat model with a misleading filename");
        let huge_bytes = huge_kv_gguf_bytes();
        let unknown_bytes = arch_gguf_bytes("totally-new-arch", "unverified fixture");
        std::fs::write(main_dir.join(main_file), &main_bytes).unwrap();
        std::fs::write(v2_dir.join(v2_file), &v2_bytes).unwrap();
        std::fs::write(huge_dir.join(huge_file), &huge_bytes).unwrap();
        std::fs::write(unknown_dir.join(unknown_file), &unknown_bytes).unwrap();
        let state = Arc::new(App::for_test(&d.path().join("profile")));
        state.settings.lock().unwrap().active_library = Some(root.clone());
        state.settings.lock().unwrap().endpoints = vec!["http://127.0.0.1:9".into()];
        let handle = exact_llama_handle(&state);
        let req = |folder: &str, file: &str| PlanReq {
            repo: repo.into(), file: Some(file.into()), engine: Some("llama_cpp".into()),
            library_root: Some(root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id: Some(format!("{repo}/{folder}/{file}")),
            download_projector: false,
        };

        let supported = plan(&state, &handle, req("v2", v2_file)).await
            .unwrap_or_else(|e| panic!("a chat architecture in the selected v2 row plans even when the file name says eagle3: {e}"));
        assert_eq!(supported["revision"], json!("v2"), "{supported}");
        assert_ne!(supported["verdict"]["level"], json!("unsupported"), "{supported}");
        assert!(matches!(supported["verdict"]["level"].as_str(), Some("smooth" | "slow")), "a compatible row keeps a compatibility verdict: {supported}");
        assert_eq!(supported["ok"], json!(true), "{supported}");

        let err = plan(&state, &handle, req("main", main_file)).await
            .expect_err("a draft head selected in main is structurally unsupported even beside a compatible v2 row");
        assert!(err.contains("plan_unsupported"), "a confirmed impossible kind is blocked: {err}");

        let huge = plan(&state, &handle, req("huge", huge_file)).await
            .unwrap_or_else(|e| panic!("an insufficient estimate warns but still plans: {e}"));
        assert_eq!(huge["verdict"]["level"], json!("insufficient"), "an insufficient estimate warns but still plans: {huge}");
        assert_eq!(huge["ok"], json!(true), "the estimate alone never refuses an attempt: {huge}");
        let unknown = plan(&state, &handle, req("unknown", unknown_file)).await
            .unwrap_or_else(|e| panic!("an unverified architecture warns but still plans: {e}"));
        assert_eq!(unknown["verdict"]["level"], json!("slow"), "{unknown}");
        assert_eq!(unknown["verdict"]["level_label"], json!("unverified"), "{unknown}");
        assert_eq!(unknown["ok"], json!(true), "{unknown}");
        assert_eq!(std::fs::read(main_dir.join(main_file)).unwrap(), main_bytes);
        assert_eq!(std::fs::read(v2_dir.join(v2_file)).unwrap(), v2_bytes);
        assert_eq!(std::fs::read(huge_dir.join(huge_file)).unwrap(), huge_bytes);
        assert_eq!(std::fs::read(unknown_dir.join(unknown_file)).unwrap(), unknown_bytes);
    }

    /// Devin #364 non-severe 2: a published vision projector missing beside an exact local row is offered as an explicit
    /// download entry (from cached repository metadata, never by requerying Hub main); default runs do not fetch it.
    #[tokio::test]
    async fn exact_llama_cpp_offers_missing_published_projector_without_silent_download() {
        let _budget = crate::real::qeng::budget_env::BudgetEnv::unset();
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let repo = "synthetic/Vision-Row-GGUF";
        let file = "nested/model-Q4_K_M.gguf";
        let model_bytes = arch_gguf_bytes("gemma3", "vision fixture");
        let dir = root.join("models").join(repo).join("main");
        std::fs::create_dir_all(dir.join("nested")).unwrap();
        std::fs::write(dir.join(file), &model_bytes).unwrap();
        let state = Arc::new(App::for_test(&d.path().join("profile")));
        state.settings.lock().unwrap().active_library = Some(root.clone());
        let probe = cached_probe_with_mmproj(repo, "main", "mmproj-F16.GGUF", 2_000_000_000, &"a".repeat(64));
        state.probes.lock().unwrap().insert(format!("{}#auto", repo.to_ascii_lowercase()), (std::time::Instant::now(), Arc::new(probe), 0));
        let handle = exact_llama_handle(&state);
        let req = PlanReq {
            repo: repo.into(), file: Some(file.into()), engine: Some("llama_cpp".into()),
            library_root: Some(root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id: Some(format!("{repo}/main/{file}")),
            download_projector: false,
        };
        let pj = plan(&state, &handle, req).await.unwrap_or_else(|e| panic!("a vision exact row with a published missing projector plans: {e}"));
        assert_eq!(pj["multimodal"]["understands_images"], json!(true), "{pj}");
        assert_eq!(pj["multimodal"]["projector_fetchable"], json!(true), "the published projector stays fetchable: {pj}");
        assert_eq!(pj["multimodal"]["projector_present"], json!(false), "the projector is not local: {pj}");
        let downloads = pj["downloads"].as_array().expect("downloads");
        assert_eq!(downloads.len(), 2, "weights plus the published projector entry: {pj}");
        assert_eq!(downloads[1]["name"], json!("mmproj-F16.GGUF"), "{pj}");
        assert_eq!(downloads[1]["reuse"], json!(false), "the missing projector is a fetch, not reuse: {pj}");
        let stored = state.plans.lock().unwrap().get(pj["id"].as_str().unwrap()).cloned().expect("stored plan");
        assert_eq!(stored.files.len(), 1, "the default plan must not include the missing projector in the run's fetch list: {pj}");
        assert_eq!(pj["confirm"]["required"], json!(false), "the default plan does not ask to download the big projector: {pj}");
        assert!(guard::check_run(&pj, false).is_ok(), "the default plan needs no projector download approval: {pj}");
        assert!(!dir.join("mmproj-F16.GGUF").exists(), "planning downloads nothing silently");
        assert_eq!(std::fs::read(dir.join(file)).unwrap(), model_bytes, "the selected model file is untouched");

        // The explicit "download the projector" action is the only path that adds it to the run's fetch list.
        let req = PlanReq {
            repo: repo.into(), file: Some(file.into()), engine: Some("llama_cpp".into()),
            library_root: Some(root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id: Some(format!("{repo}/main/{file}")),
            download_projector: true,
        };
        let chosen = plan(&state, &handle, req).await.unwrap_or_else(|e| panic!("the explicit projector download plan works: {e}"));
        assert_eq!(chosen["projector_download"], json!(true), "{chosen}");
        assert!(chosen["download_gb"].as_f64().unwrap_or(0.0) >= 2.0, "the explicit choice accounts for the projector fetch: {chosen}");
        assert_eq!(chosen["confirm"]["required"], json!(true), "the explicit big projector download needs approval: {chosen}");
        let refused = guard::check_run(&chosen, false).expect_err("the big projector download needs the user's yes");
        assert_eq!(refused.coded.code, Code::GuardConfirmNeeded, "{}", refused.plain());
        guard::check_run(&chosen, true).expect("confirmation approves the exact explicit projector download");
        let stored = state.plans.lock().unwrap().get(chosen["id"].as_str().unwrap()).cloned().expect("stored explicit plan");
        assert_eq!(stored.files.len(), 2, "the explicit plan includes the missing projector: {chosen}");
        assert_eq!(stored.files[1].0, "mmproj-F16.GGUF");
        assert_eq!(chosen["downloads"][1]["reuse"], json!(false), "{chosen}");
        assert!(!dir.join("mmproj-F16.GGUF").exists(), "even the explicit plan fetches nothing until the user starts it");
    }

    /// Withheld #364 non-severe: projector metadata must match the selected row's registry and revision.
    /// A ModelScope probe never lends its projector to a Hugging Face/unknown-sourced row, the matched
    /// registry and endpoint travel into the plan and downloader entries, and an explicit ModelScope
    /// selection stays locked to that registry.
    #[tokio::test]
    async fn exact_llama_cpp_projector_matches_the_rows_registry_and_revision() {
        let _budget = crate::real::qeng::budget_env::BudgetEnv::unset();
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let repo = "synthetic/Vision-Registry-GGUF";
        let file = "model-Q4_K_M.gguf";
        let model_bytes = arch_gguf_bytes("llama", "vision registry fixture");
        let main_dir = root.join("models").join(repo).join("main");
        let v2_dir = root.join("models").join(repo).join("v2");
        std::fs::create_dir_all(&main_dir).unwrap();
        std::fs::create_dir_all(&v2_dir).unwrap();
        std::fs::write(main_dir.join(file), &model_bytes).unwrap();
        std::fs::write(v2_dir.join(file), &model_bytes).unwrap();
        let state = Arc::new(App::for_test(&d.path().join("profile")));
        state.settings.lock().unwrap().active_library = Some(root.clone());
        let handle = exact_llama_handle(&state);
        let req = |folder: &str, source: Option<&str>| PlanReq {
            repo: repo.into(), file: Some(file.into()), engine: Some("llama_cpp".into()),
            library_root: Some(root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: source.map(str::to_string),
            library_id: Some(format!("{repo}/{folder}/{file}")), download_projector: false,
        };
        let ms_probe = cached_probe_with_mmproj_at(repo, "main", "mmproj-ms.gguf", 4096, &"b".repeat(64), plinth_hub::RepoSource::ModelScope, "http://127.0.0.1:9/ms");
        state.probes.lock().unwrap().insert(format!("{}@main#modelscope", repo.to_ascii_lowercase()), (std::time::Instant::now(), Arc::new(ms_probe), 0));

        // Only a ModelScope probe is cached: an untrusted/unknown-source HF row and an explicit HF row omit the offer.
        for source in [None, Some("huggingface")] {
            let pj = plan(&state, &handle, req("main", source)).await.unwrap_or_else(|e| panic!("{source:?}: {e}"));
            assert_eq!(pj["multimodal"]["projector_fetchable"], json!(false), "ModelScope projector is never borrowed: {pj}");
            assert_eq!(pj["downloads"].as_array().unwrap().len(), 1, "no projector entry from the other registry: {pj}");
            assert_eq!(pj["multimodal"]["understands_images"], json!(false), "the foreign projector never marks the row vision-capable: {pj}");
            assert!(!main_dir.join("mmproj-ms.gguf").exists());
        }

        // A Hugging Face probe with its own endpoint is matched and carried through to every source field.
        let hf_probe = cached_probe_with_mmproj_at(repo, "main", "mmproj-hf.gguf", 4096, &"a".repeat(64), plinth_hub::RepoSource::HuggingFace, "http://127.0.0.1:9/hf");
        state.probes.lock().unwrap().insert(format!("{}#auto", repo.to_ascii_lowercase()), (std::time::Instant::now(), Arc::new(hf_probe), 0));
        let pj = plan(&state, &handle, req("main", None)).await.unwrap();
        let downloads = pj["downloads"].as_array().unwrap();
        assert_eq!(downloads.len(), 2, "{pj}");
        assert_eq!(downloads[1]["name"], json!("mmproj-hf.gguf"), "{pj}");
        assert_eq!(downloads[1]["source"], json!("huggingface"), "{pj}");
        assert_eq!(downloads[1]["source_endpoint"], json!("http://127.0.0.1:9/hf"), "{pj}");
        assert_eq!(pj["source_authority"], json!("huggingface"), "{pj}");
        assert_eq!(pj["source_authority_endpoint"], json!("http://127.0.0.1:9/hf"), "{pj}");
        assert_eq!(pj["source_locked"], json!(false), "{pj}");
        let chosen = plan(&state, &handle, req("main", Some("huggingface"))).await.unwrap();
        assert_eq!(chosen["downloads"][1]["name"], json!("mmproj-hf.gguf"), "{chosen}");
        assert_eq!(chosen["downloads"][1]["source_endpoint"], json!("http://127.0.0.1:9/hf"), "{chosen}");
        assert_eq!(chosen["source_locked"], json!(true), "an explicit HF source is locked even without smart source: {chosen}");

        // An explicit ModelScope row picks its own ModelScope probe even while an HF probe is also cached,
        // and the plan locks the registry/endpoint so the downloader cannot wander to the other registry.
        let ms_chosen = plan(&state, &handle, req("main", Some("modelscope"))).await.unwrap();
        assert_eq!(ms_chosen["downloads"][1]["name"], json!("mmproj-ms.gguf"), "{ms_chosen}");
        assert_eq!(ms_chosen["downloads"][1]["source"], json!("modelscope"), "{ms_chosen}");
        assert_eq!(ms_chosen["downloads"][1]["source_endpoint"], json!("http://127.0.0.1:9/ms"), "{ms_chosen}");
        assert_eq!(ms_chosen["source_authority"], json!("modelscope"), "{ms_chosen}");
        assert_eq!(ms_chosen["source_authority_endpoint"], json!("http://127.0.0.1:9/ms"), "{ms_chosen}");
        assert_eq!(ms_chosen["source_explicit"], json!(true), "{ms_chosen}");
        assert_eq!(ms_chosen["source_locked"], json!(true), "{ms_chosen}");

        // A v2 row never uses a main probe, and without its own known registry the ModelScope v2 offer is omitted.
        state.probes.lock().unwrap().clear();
        let ms_v2 = cached_probe_with_mmproj_at(repo, "v2", "mmproj-v2-ms.gguf", 4096, &"c".repeat(64), plinth_hub::RepoSource::ModelScope, "http://127.0.0.1:9/ms-v2");
        state.probes.lock().unwrap().insert(format!("{}@v2#modelscope", repo.to_ascii_lowercase()), (std::time::Instant::now(), Arc::new(ms_v2), 0));
        let unknown_v2 = plan(&state, &handle, req("v2", None)).await.unwrap();
        assert_eq!(unknown_v2["multimodal"]["projector_fetchable"], json!(false), "{unknown_v2}");
        assert_eq!(unknown_v2["downloads"].as_array().unwrap().len(), 1, "{unknown_v2}");
        let ms_v2_plan = plan(&state, &handle, req("v2", Some("modelscope"))).await.unwrap();
        assert_eq!(ms_v2_plan["revision"], json!("v2"), "{ms_v2_plan}");
        assert_eq!(ms_v2_plan["downloads"][1]["name"], json!("mmproj-v2-ms.gguf"), "{ms_v2_plan}");
        assert_eq!(ms_v2_plan["downloads"][1]["source_endpoint"], json!("http://127.0.0.1:9/ms-v2"), "{ms_v2_plan}");
        assert_eq!(ms_v2_plan["source_locked"], json!(true), "{ms_v2_plan}");
        assert!(!main_dir.join("mmproj-hf.gguf").exists() && !v2_dir.join("mmproj-v2-ms.gguf").exists(), "planning downloads nothing");
    }

    /// r4967715711: the explicit library_id keeps the selected v2 row through the projector download
    /// plan and the real loopback download target, never main or the matching import, and a stale row is refused.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exact_llama_cpp_projector_download_writes_only_the_selected_v2_row() {
        let _budget = crate::real::qeng::budget_env::BudgetEnv::unset();
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let repo = "synthetic/Projector-Row-GGUF";
        let file = "nested/model-Q4_K_M.gguf";
        let main_bytes = arch_gguf_bytes("llama", "projector main fixture");
        let v2_bytes = arch_gguf_bytes("gemma3", "projector v2 fixture");
        let main_dir = root.join("models").join(repo).join("main");
        let v2_dir = root.join("models").join(repo).join("v2");
        let import_dir = root.join("models/local/Projector-Import/imported");
        for dir in [&main_dir, &v2_dir, &import_dir] { std::fs::create_dir_all(dir.join("nested")).unwrap(); }
        std::fs::write(main_dir.join(file), &main_bytes).unwrap();
        std::fs::write(v2_dir.join(file), &v2_bytes).unwrap();
        std::fs::write(import_dir.join(file), &main_bytes).unwrap();
        projector_fake_llama_build(&root);

        let projector_bytes = b"synthetic projector fixture bytes".to_vec();
        let hits = Arc::new(Mutex::new(Vec::new()));
        let suffix = format!("/{repo}/resolve/v2/mmproj-F16.GGUF");
        let url = projector_fake_server(projector_bytes.clone(), suffix.clone(), hits.clone()).await;
        let state = Arc::new(App::for_test(&d.path().join("profile")));
        state.settings.lock().unwrap().active_library = Some(root.clone());
        state.settings.lock().unwrap().endpoints = vec![url.clone()];
        let probe = cached_probe_with_mmproj_at(
            repo, "v2", "mmproj-F16.GGUF", projector_bytes.len() as u64,
            &plinth_core::hash::sha256_bytes(&projector_bytes), plinth_hub::RepoSource::HuggingFace, &url,
        );
        state.probes.lock().unwrap().insert(
            format!("{}@v2#auto", repo.to_ascii_lowercase()),
            (std::time::Instant::now(), Arc::new(probe), 0),
        );
        let handle = exact_llama_handle(&state);
        let v2_id = format!("{repo}/v2/{file}");
        let make_req = |download_projector: bool, library_id: String| PlanReq {
            repo: repo.into(), file: Some(file.into()), engine: Some("llama_cpp".into()),
            library_root: Some(root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id: Some(library_id),
            download_projector,
        };
        let pj = plan(&state, &handle, make_req(true, v2_id.clone())).await.unwrap_or_else(|e| panic!("explicit v2 projector plan: {e}"));
        assert_eq!(pj["library_id"], json!(v2_id), "{pj}");
        assert_eq!(pj["revision"], json!("v2"), "the selected row's folder is planned: {pj}");
        assert_eq!(pj["file"], json!(file), "{pj}");
        assert_eq!(pj["source_exact_row"], json!(true), "{pj}");
        assert!(pj["preferred_local"].is_null(), "an exact v2 row never falls back to the matching import: {pj}");
        let downloads = pj["downloads"].as_array().unwrap();
        assert_eq!(downloads.len(), 2, "{pj}");
        assert_eq!(downloads[0]["reuse"], json!(true), "{pj}");
        assert_eq!(downloads[1]["name"], json!("mmproj-F16.GGUF"), "{pj}");
        assert_eq!(downloads[1]["reuse"], json!(false), "{pj}");
        assert_eq!(downloads[1]["source"], json!("huggingface"), "{pj}");
        assert_eq!(downloads[1]["source_endpoint"], json!(url), "{pj}");
        assert_eq!(pj["source_authority_endpoint"], json!(url), "{pj}");
        assert_eq!(pj["confirm"]["required"], json!(false), "a small loopback projector needs no big-action confirmation: {pj}");
        let stored = state.plans.lock().unwrap().get(pj["id"].as_str().unwrap()).cloned().expect("stored explicit plan");
        assert_eq!(stored.revision, "v2");
        assert_eq!(stored.file_label, file);
        assert_eq!(stored.files.len(), 2);
        assert_eq!(stored.files[1].0, "mmproj-F16.GGUF");

        use tauri::Listener;
        let seen = Arc::new(Mutex::new(Vec::<Value>::new()));
        let sink = seen.clone();
        handle.listen("task://progress", move |event| {
            if let Ok(v) = serde_json::from_str::<Value>(event.payload()) { sink.lock().unwrap().push(v); }
        });
        let ctl = Arc::new(TaskCtl::default());
        run(state.clone(), handle.clone(), "task-projector".into(), stored, "download_only".into(), ctl).await;
        let events = seen.lock().unwrap().clone();
        assert!(events.iter().all(|e| e["state"] != "error"), "projector download run failed: {events:?}");
        assert!(events.iter().any(|e| e["step"] == "download" && e["state"] == "done"), "download finished: {events:?}");

        let project = v2_dir.join("mmproj-F16.GGUF");
        assert_eq!(std::fs::read(&project).unwrap(), projector_bytes, "projector written in the selected v2 row's folder");
        assert!(!main_dir.join("mmproj-F16.GGUF").exists(), "never written into main");
        assert!(!import_dir.join("mmproj-F16.GGUF").exists(), "never written into the matching import");
        assert_eq!(std::fs::read(main_dir.join(file)).unwrap(), main_bytes, "main model unchanged");
        assert_eq!(std::fs::read(v2_dir.join(file)).unwrap(), v2_bytes, "v2 model unchanged");
        assert_eq!(std::fs::read(import_dir.join(file)).unwrap(), main_bytes, "import model unchanged");
        let hit_list = hits.lock().unwrap().clone();
        assert!(!hit_list.is_empty(), "the projector was fetched from the loopback fixture");
        assert!(hit_list.iter().all(|h| h.ends_with(&suffix)), "only the selected v2 projector path was requested: {hit_list:?}");
        assert!(hit_list.iter().all(|h| !h.contains("model-Q4_K_M")), "no model weights were fetched: {hit_list:?}");

        // Switching the exact selection to main plans main, not the v2 row and not the import.
        let main_id = format!("{repo}/main/{file}");
        let main_plan = plan(&state, &handle, make_req(false, main_id.clone())).await.unwrap();
        assert_eq!(main_plan["library_id"], json!(main_id), "{main_plan}");
        assert_eq!(main_plan["revision"], json!("main"), "{main_plan}");
        assert_eq!(main_plan["file"], json!(file), "{main_plan}");
        assert!(main_plan["preferred_local"].is_null(), "{main_plan}");
        assert!(!main_dir.join("mmproj-F16.GGUF").exists());

        // A stale/deleted v2 row is refused before any download starts and never falls back to main/import.
        std::fs::remove_file(v2_dir.join(file)).unwrap();
        let before = hits.lock().unwrap().len();
        let stale = plan(&state, &handle, make_req(true, v2_id.clone())).await.expect_err("a stale v2 selection is refused");
        assert!(stale.contains("plan_needs_files"), "the stale row refusal is explicit: {stale}");
        assert_eq!(hits.lock().unwrap().len(), before, "a refused plan starts no download");
        assert_eq!(std::fs::read(&project).unwrap(), projector_bytes, "existing file is not touched by the refusal");
        assert_eq!(std::fs::read(main_dir.join(file)).unwrap(), main_bytes);
        assert_eq!(std::fs::read(import_dir.join(file)).unwrap(), main_bytes);
    }

    async fn run_exact_plan_and_events(
        state: &Arc<App>, handle: &tauri::AppHandle, task_id: &str, plan: PlanRec,
    ) -> Vec<Value> {
        use tauri::Listener;
        let seen = Arc::new(Mutex::new(Vec::<Value>::new()));
        let sink = seen.clone();
        let tid = task_id.to_string();
        handle.listen("task://progress", move |event| {
            if let Ok(v) = serde_json::from_str::<Value>(event.payload()) {
                if v["task_id"].as_str() == Some(tid.as_str()) { sink.lock().unwrap().push(v); }
            }
        });
        run(state.clone(), handle.clone(), task_id.to_string(), plan, "download_only".into(), Arc::new(TaskCtl::default())).await;
        let out = seen.lock().unwrap().clone();
        out
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn explicit_projector_source_is_bound_in_preview_queue_and_real_http_both_sources() {
        let _budget = crate::real::qeng::budget_env::BudgetEnv::unset();
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let repo = "synthetic/Explicit-Source-GGUF";
        let file = "nested/model-Q4_K_M.gguf";
        let model_bytes = arch_gguf_bytes("llama", "explicit source fixture");
        let row = root.join("models").join(repo).join("main");
        std::fs::create_dir_all(row.join("nested")).unwrap();
        std::fs::write(row.join(file), &model_bytes).unwrap();
        projector_fake_llama_build(&root);

        let shared = "mmproj-shared.gguf";
        let hf_bytes = b"synthetic Hugging Face projector bytes".to_vec();
        let ms_bytes = b"synthetic ModelScope projector bytes, different digest".to_vec();
        let hf_hits = Arc::new(Mutex::new(Vec::new()));
        let ms_hits = Arc::new(Mutex::new(Vec::new()));
        let suffix = format!("/{repo}/resolve/main/{shared}");
        let hf_url = projector_fake_server(hf_bytes.clone(), suffix.clone(), hf_hits.clone()).await;
        let ms_url = projector_fake_server(ms_bytes.clone(), suffix.clone(), ms_hits.clone()).await;

        let state = Arc::new(App::for_test(&d.path().join("profile")));
        {
            let mut probes = state.probes.lock().unwrap();
            for (source, bytes, url) in [
                (plinth_hub::RepoSource::HuggingFace, &hf_bytes, &hf_url),
                (plinth_hub::RepoSource::ModelScope, &ms_bytes, &ms_url),
            ] {
                let sha = plinth_core::hash::sha256_bytes(bytes);
                let probe = cached_probe_with_mmproj_at(repo, "main", shared, bytes.len() as u64, &sha, source, url);
                probes.insert(
                    format!("{}@main#{}", repo.to_ascii_lowercase(), source.as_str()),
                    (std::time::Instant::now(), Arc::new(probe), 0),
                );
            }
        }
        let handle = exact_llama_handle(&state);
        let req = |source: &str| PlanReq {
            repo: repo.into(), file: Some(file.into()), engine: Some("llama_cpp".into()),
            library_root: Some(root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: Some(source.into()),
            library_id: Some(format!("{repo}/main/{file}")), download_projector: true,
        };

        for (source, order, smart, expected_bytes, expected_url, own_hits, other_hits, other_name) in [
            ("huggingface", plinth_runtime::download::SourceOrder::ModelScopeOnly, false, &hf_bytes, &hf_url, &hf_hits, &ms_hits, "ModelScope"),
            ("huggingface", plinth_runtime::download::SourceOrder::ModelScopeFirst, true, &hf_bytes, &hf_url, &hf_hits, &ms_hits, "ModelScope"),
            ("modelscope", plinth_runtime::download::SourceOrder::HuggingFaceOnly, false, &ms_bytes, &ms_url, &ms_hits, &hf_hits, "Hugging Face"),
            ("modelscope", plinth_runtime::download::SourceOrder::HuggingFaceFirst, true, &ms_bytes, &ms_url, &ms_hits, &hf_hits, "Hugging Face"),
        ] {
            {
                let mut s = state.settings.lock().unwrap();
                s.active_library = Some(root.clone());
                s.endpoints = vec![hf_url.clone()];
                s.modelscope_endpoints = vec![ms_url.clone()];
                s.source_order = order;
                s.smart_source = smart;
            }
            let settings_before = {
                let s = state.settings.lock().unwrap();
                (s.source_order, s.smart_source, s.endpoints.clone(), s.modelscope_endpoints.clone())
            };
            own_hits.lock().unwrap().clear();
            other_hits.lock().unwrap().clear();
            let projector_path = row.join(shared);
            if projector_path.exists() { std::fs::remove_file(&projector_path).unwrap(); }
            let _ = std::fs::remove_dir_all(root.join("store"));
            let _ = std::fs::remove_dir_all(root.join("downloads"));

            let pj = plan(&state, &handle, req(source)).await.unwrap_or_else(|e| panic!("{source} plan: {e}"));
            let stored = state.plans.lock().unwrap().get(pj["id"].as_str().unwrap()).cloned().expect("stored explicit source plan");
            let events = run_exact_plan_and_events(&state, &handle, &format!("task-explicit-{source}-{smart}"), stored.clone()).await;
            let own = own_hits.lock().unwrap().clone();
            let other = other_hits.lock().unwrap().clone();
            let expected_sha = plinth_core::hash::sha256_bytes(expected_bytes);

            assert!(events.iter().all(|e| e["state"] != "error"), "{source} run failed: {events:?}");
            assert!(events.iter().any(|e| e["step"] == "download" && e["state"] == "done"), "{source} download did not finish: {events:?}");
            assert_eq!(std::fs::read(&projector_path).unwrap().as_slice(), expected_bytes.as_slice(), "{source} wrote the selected registry's projector bytes");
            assert_eq!(std::fs::read(row.join(file)).unwrap(), model_bytes, "{source} left the selected weights untouched");
            assert!(!own.is_empty(), "{source} projector was fetched from its own loopback endpoint: {own:?}");
            assert!(own.iter().all(|h| h.ends_with(&suffix)), "{source} requested only its projector path: {own:?}");
            assert!(own.iter().all(|h| !h.contains("model-Q4_K_M")), "{source} fetched no unrelated weights: {own:?}");
            assert!(other.is_empty(), "{source} must not contact {other_name}: {other:?}");

            assert_eq!(pj["source_authority"], json!(source), "{pj}");
            assert_eq!(pj["source_authority_endpoint"], json!(expected_url), "{pj}");
            assert_eq!(pj["source_explicit"], json!(true), "{pj}");
            assert_eq!(pj["source_locked"], json!(true), "{source} explicit selection must bind the plan: {pj}");
            let downloads = pj["downloads"].as_array().unwrap();
            assert_eq!(downloads.len(), 2, "{pj}");
            assert_eq!(downloads[0]["reuse"], json!(true), "{pj}");
            assert_eq!(downloads[1]["name"], json!(shared), "{pj}");
            assert_eq!(downloads[1]["reuse"], json!(false), "{pj}");
            assert_eq!(downloads[1]["source"], json!(source), "{pj}");
            assert_eq!(downloads[1]["source_endpoint"], json!(expected_url), "{pj}");
            assert_eq!(stored.files.len(), 2, "queue carries weights + projector: {pj}");
            assert_eq!(stored.files[1].0, shared);
            assert_eq!(stored.files[1].2.as_deref(), Some(expected_sha.as_str()), "queue keeps the selected source's projector digest: {pj}");

            let settings_after = {
                let s = state.settings.lock().unwrap();
                (s.source_order, s.smart_source, s.endpoints.clone(), s.modelscope_endpoints.clone())
            };
            assert_eq!(settings_after, settings_before, "run must not change the global/settings snapshot");
        }
    }

    #[tokio::test]
    async fn cached_projector_named_revisions_are_case_sensitive_and_only_resolved_commits_ignore_case() {
        let _budget = crate::real::qeng::budget_env::BudgetEnv::unset();
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let file = "model-Q4_K_M.gguf";
        let model_bytes = arch_gguf_bytes("llama", "named revision fixture");
        let state = Arc::new(App::for_test(&d.path().join("profile")));
        state.settings.lock().unwrap().active_library = Some(root.clone());
        let handle = exact_llama_handle(&state);
        let req = |repo: &str, folder: &str, source: Option<&str>| PlanReq {
            repo: repo.into(), file: Some(file.into()), engine: Some("llama_cpp".into()),
            library_root: Some(root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: source.map(str::to_string),
            library_id: Some(format!("{repo}/{folder}/{file}")), download_projector: true,
        };
        let make_row = |repo: &str, folder: &str| {
            let dir = root.join("models").join(repo).join(folder);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(file), &model_bytes).unwrap();
        };

        // Only V2 is cached: a v2 row must not borrow it, while V2 itself still matches exactly.
        // Separate repos keep the case-only folder names distinct on case-insensitive Windows volumes.
        let repo_wrong_lower = "synthetic/Wrong-Version-Lower-GGUF";
        make_row(repo_wrong_lower, "v2");
        let upper_sha = "1".repeat(64);
        let wrong = cached_probe_with_mmproj_at(repo_wrong_lower, "V2", "mmproj-V2-only.gguf", 4096, &upper_sha, plinth_hub::RepoSource::HuggingFace, "http://127.0.0.1:9/v2-upper");
        state.probes.lock().unwrap().insert(
            format!("{}@V2#huggingface", repo_wrong_lower.to_ascii_lowercase()),
            (std::time::Instant::now(), Arc::new(wrong), 0),
        );
        let v2_lower = plan(&state, &handle, req(repo_wrong_lower, "v2", Some("huggingface"))).await.unwrap();
        assert_eq!(v2_lower["downloads"].as_array().unwrap().len(), 1, "only-wrong-version cache must not offer a projector: {v2_lower}");
        assert_eq!(v2_lower["multimodal"]["projector_fetchable"], json!(false), "{v2_lower}");
        assert_eq!(v2_lower["multimodal"]["understands_images"], json!(false), "{v2_lower}");
        let repo_wrong_upper = "synthetic/Wrong-Version-Upper-GGUF";
        make_row(repo_wrong_upper, "V2");
        let wrong_upper = cached_probe_with_mmproj_at(repo_wrong_upper, "V2", "mmproj-V2-only.gguf", 4096, &upper_sha, plinth_hub::RepoSource::HuggingFace, "http://127.0.0.1:9/v2-upper");
        state.probes.lock().unwrap().insert(
            format!("{}@V2#huggingface", repo_wrong_upper.to_ascii_lowercase()),
            (std::time::Instant::now(), Arc::new(wrong_upper), 0),
        );
        let v2_upper = plan(&state, &handle, req(repo_wrong_upper, "V2", Some("huggingface"))).await.unwrap();
        assert_eq!(v2_upper["downloads"].as_array().unwrap().len(), 2, "exact V2 row keeps its own cached projector: {v2_upper}");
        assert_eq!(v2_upper["downloads"][1]["name"], json!("mmproj-V2-only.gguf"), "{v2_upper}");

        // The special-case main branch must also be exact: a Main probe cannot answer a lowercase main row.
        let repo_main_lower = "synthetic/Main-Case-Lower-GGUF";
        make_row(repo_main_lower, "main");
        let main_upper = cached_probe_with_mmproj_at(repo_main_lower, "Main", "mmproj-Main-only.gguf", 4096, &"2".repeat(64), plinth_hub::RepoSource::HuggingFace, "http://127.0.0.1:9/main-upper");
        state.probes.lock().unwrap().insert(
            format!("{}@Main#huggingface", repo_main_lower.to_ascii_lowercase()),
            (std::time::Instant::now(), Arc::new(main_upper), 0),
        );
        let main_lower = plan(&state, &handle, req(repo_main_lower, "main", Some("huggingface"))).await.unwrap();
        assert_eq!(main_lower["downloads"].as_array().unwrap().len(), 1, "main row must not borrow a Main branch projector: {main_lower}");
        assert_eq!(main_lower["multimodal"]["projector_fetchable"], json!(false), "{main_lower}");
        let repo_main_upper = "synthetic/Main-Case-Upper-GGUF";
        make_row(repo_main_upper, "Main");
        let main_exact_probe = cached_probe_with_mmproj_at(repo_main_upper, "Main", "mmproj-Main-only.gguf", 4096, &"2".repeat(64), plinth_hub::RepoSource::HuggingFace, "http://127.0.0.1:9/main-upper");
        state.probes.lock().unwrap().insert(
            format!("{}@Main#huggingface", repo_main_upper.to_ascii_lowercase()),
            (std::time::Instant::now(), Arc::new(main_exact_probe), 0),
        );
        let main_exact = plan(&state, &handle, req(repo_main_upper, "Main", Some("huggingface"))).await.unwrap();
        assert_eq!(main_exact["downloads"].as_array().unwrap().len(), 2, "exact Main row keeps its own projector: {main_exact}");

        // V2/v2 cache order, same projector filename but different digest: each row gets only its own branch's digest/endpoint.
        let repo_order_lower = "synthetic/Branch-Order-Lower-GGUF";
        make_row(repo_order_lower, "v2");
        let repo_order_upper = "synthetic/Branch-Order-Upper-GGUF";
        make_row(repo_order_upper, "V2");
        let shared = "mmproj-shared.gguf";
        let low_digest = "3".repeat(64);
        let up_digest = "4".repeat(64);
        for (upper_newer, round) in [(true, "V2 newer"), (false, "v2 newer")] {
            let now = std::time::Instant::now();
            let (at_low, at_up) = if upper_newer {
                (now - std::time::Duration::from_secs(20), now)
            } else {
                (now, now - std::time::Duration::from_secs(20))
            };
            for (order_repo, folder, endpoint) in [
                (repo_order_lower, "v2", "http://127.0.0.1:9/branch-v2"),
                (repo_order_upper, "V2", "http://127.0.0.1:9/branch-V2"),
            ] {
                let low = cached_probe_with_mmproj_at(order_repo, "v2", shared, 4096, &low_digest, plinth_hub::RepoSource::HuggingFace, "http://127.0.0.1:9/branch-v2");
                let upper = cached_probe_with_mmproj_at(order_repo, "V2", shared, 4096, &up_digest, plinth_hub::RepoSource::HuggingFace, "http://127.0.0.1:9/branch-V2");
                {
                    let mut probes = state.probes.lock().unwrap();
                    probes.insert(format!("{}@v2#huggingface", order_repo.to_ascii_lowercase()), (at_low, Arc::new(low), 0));
                    probes.insert(format!("{}@V2#huggingface", order_repo.to_ascii_lowercase()), (at_up, Arc::new(upper), 0));
                }
                let pj = plan(&state, &handle, req(order_repo, folder, Some("huggingface"))).await.unwrap();
                let stored = state.plans.lock().unwrap().get(pj["id"].as_str().unwrap()).cloned().unwrap();
                let want_digest = if folder == "v2" { &low_digest } else { &up_digest };
                assert_eq!(pj["downloads"][1]["source_endpoint"], json!(endpoint), "{round} {folder}: {pj}");
                assert_eq!(stored.files[1].2.as_deref(), Some(want_digest.as_str()), "{round} {folder}: {pj}");
            }
        }

        // Only resolved commit hashes compare with hash semantics (hex case-insensitive).
        let repo_commit = "synthetic/Commit-Hash-GGUF";
        let commit_upper = "ABCDEF0123456789ABCDEF0123456789ABCDEF01".to_string();
        let commit_lower = commit_upper.to_ascii_lowercase();
        let commit_digest = "5".repeat(64);
        let commit_probe = cached_probe_with_mmproj_at(repo_commit, &commit_upper, "mmproj-commit.gguf", 4096, &commit_digest, plinth_hub::RepoSource::HuggingFace, "http://127.0.0.1:9/commit");
        state.probes.lock().unwrap().insert(
            format!("{}@{}#huggingface", repo_commit.to_ascii_lowercase(), commit_upper),
            (std::time::Instant::now(), Arc::new(commit_probe), 0),
        );
        let matched = cached_exact_row_projector(&state, repo_commit, &commit_lower, Some(plinth_hub::RepoSource::HuggingFace)).expect("commit folder matches its uppercase commit probe");
        assert_eq!(matched.file, "mmproj-commit.gguf");
        assert_eq!(matched.endpoint, "http://127.0.0.1:9/commit");
        assert_eq!(matched.sha256.as_deref(), Some(commit_digest.as_str()));
        let repo_resolved = "synthetic/Commit-Resolved-GGUF";
        let mut resolved_probe = cached_probe_with_mmproj_at(repo_resolved, "main", "mmproj-resolved.gguf", 4096, &"6".repeat(64), plinth_hub::RepoSource::HuggingFace, "http://127.0.0.1:9/resolved");
        resolved_probe.resolved_sha = Some(commit_upper.clone());
        state.probes.lock().unwrap().insert(
            format!("{}@main#huggingface", repo_resolved.to_ascii_lowercase()),
            (std::time::Instant::now(), Arc::new(resolved_probe), 0),
        );
        let resolved = cached_exact_row_projector(&state, repo_resolved, &commit_lower, Some(plinth_hub::RepoSource::HuggingFace)).expect("resolved commit hash matches the selected commit folder");
        assert_eq!(resolved.file, "mmproj-resolved.gguf");

        // Pure identity helper coverage for resolved_sha vs named branch and commit forms.
        let mut rep = cached_probe_with_mmproj(repo_commit, "main", "mmproj-x.gguf", 1, &"a".repeat(64));
        rep.resolved_sha = Some(commit_upper.clone());
        let mut rep_upper = cached_probe_with_mmproj(repo_commit, "Main", "mmproj-x.gguf", 1, &"a".repeat(64));
        rep_upper.resolved_sha = Some(commit_upper.clone());
        assert!(!projector_revision_matches("v2", "V2", &rep), "named refs are case-sensitive");
        assert!(projector_revision_matches("V2", "V2", &rep), "exact named ref matches");
        assert!(!projector_revision_matches("main", "Main", &rep_upper), "main/Main are distinct named refs");
        assert!(projector_revision_matches("Main", "Main", &rep_upper), "exact Main named ref matches");
        assert!(projector_revision_matches(&commit_lower, "main", &rep), "a resolved commit hash matches the selected commit folder");
        assert!(projector_revision_matches(&commit_lower, &commit_upper, &rep), "40-hex commit ids compare case-insensitively");
        assert!(!projector_revision_matches("v2", &commit_upper, &rep), "a hash never matches a named branch");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cached_projector_v2_v2_download_uses_exact_branch_and_digest() {
        let _budget = crate::real::qeng::budget_env::BudgetEnv::unset();
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let repo = "synthetic/Branch-Download-GGUF";
        let file = "nested/model-Q4_K_M.gguf";
        let model_bytes = arch_gguf_bytes("llama", "branch download fixture");
        let row = root.join("models").join(repo).join("v2");
        std::fs::create_dir_all(row.join("nested")).unwrap();
        std::fs::write(row.join(file), &model_bytes).unwrap();
        projector_fake_llama_build(&root);

        let shared = "mmproj-shared.gguf";
        let v2_bytes = b"synthetic v2 branch projector bytes".to_vec();
        let upper_bytes = b"synthetic V2 branch projector bytes".to_vec();
        let v2_hits = Arc::new(Mutex::new(Vec::new()));
        let upper_hits = Arc::new(Mutex::new(Vec::new()));
        let v2_url = projector_fake_server(v2_bytes.clone(), format!("/{repo}/resolve/v2/{shared}"), v2_hits.clone()).await;
        let upper_url = projector_fake_server(upper_bytes.clone(), format!("/{repo}/resolve/V2/{shared}"), upper_hits.clone()).await;
        let state = Arc::new(App::for_test(&d.path().join("profile")));
        {
            let mut s = state.settings.lock().unwrap();
            s.active_library = Some(root.clone());
            s.endpoints = vec![v2_url.clone(), upper_url.clone()];
            s.source_order = plinth_runtime::download::SourceOrder::HuggingFaceOnly;
            s.smart_source = false;
        }
        {
            let mut probes = state.probes.lock().unwrap();
            let low = cached_probe_with_mmproj_at(repo, "v2", shared, v2_bytes.len() as u64, &plinth_core::hash::sha256_bytes(&v2_bytes), plinth_hub::RepoSource::HuggingFace, &v2_url);
            let upper = cached_probe_with_mmproj_at(repo, "V2", shared, upper_bytes.len() as u64, &plinth_core::hash::sha256_bytes(&upper_bytes), plinth_hub::RepoSource::HuggingFace, &upper_url);
            probes.insert(format!("{}@v2#huggingface", repo.to_ascii_lowercase()), (std::time::Instant::now() - std::time::Duration::from_secs(20), Arc::new(low), 0));
            probes.insert(format!("{}@V2#huggingface", repo.to_ascii_lowercase()), (std::time::Instant::now(), Arc::new(upper), 0));
        }
        let handle = exact_llama_handle(&state);
        let pj = plan(&state, &handle, PlanReq {
            repo: repo.into(), file: Some(file.into()), engine: Some("llama_cpp".into()),
            library_root: Some(root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: Some("huggingface".into()),
            library_id: Some(format!("{repo}/v2/{file}")), download_projector: true,
        }).await.unwrap_or_else(|e| panic!("branch v2 plan: {e}"));
        let stored = state.plans.lock().unwrap().get(pj["id"].as_str().unwrap()).cloned().expect("stored branch plan");
        let events = run_exact_plan_and_events(&state, &handle, "task-branch-v2", stored.clone()).await;
        let low_hits = v2_hits.lock().unwrap().clone();
        let up_hits = upper_hits.lock().unwrap().clone();
        let expected_v2_sha = plinth_core::hash::sha256_bytes(&v2_bytes);
        assert!(events.iter().all(|e| e["state"] != "error"), "v2 branch download failed: {events:?}");
        assert_eq!(std::fs::read(row.join(shared)).unwrap(), v2_bytes, "v2 row gets the v2 branch's projector bytes");
        assert_eq!(std::fs::read(row.join(file)).unwrap(), model_bytes, "selected weights are untouched");
        assert!(!low_hits.is_empty() && low_hits.iter().all(|h| h.ends_with(&format!("/resolve/v2/{shared}"))), "only the v2 projector path is requested: {low_hits:?}");
        assert!(low_hits.iter().all(|h| !h.contains("model-Q4_K_M")), "no weights are fetched: {low_hits:?}");
        assert!(up_hits.is_empty(), "newer V2 cache entry must not be contacted for a v2 row: {up_hits:?}");
        assert_eq!(pj["revision"], json!("v2"), "{pj}");
        assert_eq!(pj["downloads"][1]["name"], json!(shared), "{pj}");
        assert_eq!(pj["downloads"][1]["source_endpoint"], json!(v2_url), "{pj}");
        assert_eq!(stored.files[1].2.as_deref(), Some(expected_v2_sha.as_str()), "queued digest is the selected v2 branch projector: {pj}");
    }

    /// Devin new 0002: Prepare for a local repository with an explicit file name but no row id
    /// must resolve that exact listed file only. A missing name is refused, never substring-matched
    /// to a near quantisation, another path, or a backup model; case-insensitive exact hits and
    /// path-qualified hits still work, duplicate basenames are ambiguous, an unspecified file keeps
    /// the normal recommendation, and exact split shard hits stay supported (#364).
    #[tokio::test]
    async fn devin_new_0002_local_plan_requires_exact_filename_without_row_id() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let state = Arc::new(App::for_test(&d.path().join("profile")));
        state.settings.lock().unwrap().active_library = Some(root.clone());
        let handle = exact_llama_handle(&state);
        let write = |repo: &str, rel: &str, fill: u8| {
            let path = root.join("models").join(repo.replace('/', std::path::MAIN_SEPARATOR_STR)).join("imported").join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mut bytes = plan_model_bytes();
            if let Some(last) = bytes.last_mut() { *last ^= fill; }
            std::fs::write(path, bytes).unwrap();
        };
        let req = |repo: &str, file: Option<&str>| PlanReq {
            repo: repo.into(), file: file.map(str::to_string), engine: Some("llama_cpp".into()),
            library_root: Some(root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id: None, download_projector: false,
        };

        // A valid exact hit plans that file; once it is missing, neither backup nor near quant is a substitute.
        write("local/demo", "model-Q4.gguf", 1);
        write("local/demo", "model-Q4-backup.gguf", 2);
        let before = plan(&state, &handle, req("local/demo", Some("model-Q4.gguf"))).await.expect("exact local file plans");
        assert_eq!(before["file"], json!("model-Q4.gguf"), "the named file is planned: {before}");
        assert_eq!(before["repo"], json!("local/demo"), "{before}");
        std::fs::remove_file(root.join("models/local/demo/imported/model-Q4.gguf")).unwrap();
        let missing = plan(&state, &handle, req("local/demo", Some("model-Q4.gguf"))).await;
        assert!(missing.as_ref().is_err_and(|e| e.contains("plan_needs_files")),
            "a missing named local file must refuse, never plan the backup: {:?}", missing.as_ref().map(|v| v["file"].clone()));

        // Similar quantisation: deleting the exact file never falls through to model-Q4_K_M.gguf via substring.
        write("local/quant", "model-Q4.gguf", 3);
        write("local/quant", "model-Q4_K_M.gguf", 4);
        let quant_exact = plan(&state, &handle, req("local/quant", Some("model-Q4.gguf"))).await.expect("exact quant plans");
        assert_eq!(quant_exact["file"], json!("model-Q4.gguf"), "{quant_exact}");
        std::fs::remove_file(root.join("models/local/quant/imported/model-Q4.gguf")).unwrap();
        let quant_missing = plan(&state, &handle, req("local/quant", Some("model-Q4.gguf"))).await;
        assert!(quant_missing.is_err(), "a missing Q4 name must not become Q4_K_M: {:?}", quant_missing.as_ref().map(|v| v["file"].clone()));
        write("local/prefix", "only-Q4_K_M.gguf", 5);
        let prefix_missing = plan(&state, &handle, req("local/prefix", Some("only-Q4.gguf"))).await;
        assert!(prefix_missing.is_err(), "a missing filename is not a prefix match: {:?}", prefix_missing.as_ref().map(|v| v["file"].clone()));

        // Paths and case: exact path/basename in another case resolves; another path never borrows a sibling basename.
        write("local/nested", "nested/Model-Q4.GGUF", 6);
        let case_hit = plan(&state, &handle, req("local/nested", Some("nested/model-q4.gguf"))).await
            .unwrap_or_else(|e| panic!("case-insensitive exact path hit plans: {e}"));
        assert_eq!(case_hit["file"], json!("nested/Model-Q4.GGUF"), "{case_hit}");
        let base_hit = plan(&state, &handle, req("local/nested", Some("model-q4.gguf"))).await
            .unwrap_or_else(|e| panic!("unique basename exact hit plans: {e}"));
        assert_eq!(base_hit["file"], json!("nested/Model-Q4.GGUF"), "{base_hit}");
        let wrong_path = plan(&state, &handle, req("local/nested", Some("other/model-q4.gguf"))).await;
        assert!(wrong_path.is_err(), "a missing path must not borrow the nested basename: {:?}", wrong_path.as_ref().map(|v| v["file"].clone()));
        // Duplicate basename in another folder is ambiguous without a path; the path-qualified hit still resolves.
        write("local/nested", "other/Model-Q4.GGUF", 7);
        let ambiguous = plan(&state, &handle, req("local/nested", Some("model-q4.gguf"))).await;
        assert!(ambiguous.is_err(), "two exact basenames without a path must be ambiguous: {:?}", ambiguous.as_ref().map(|v| v["file"].clone()));
        let path_qualified = plan(&state, &handle, req("local/nested", Some("nested/model-q4.gguf"))).await
            .unwrap_or_else(|e| panic!("path-qualified exact hit resolves despite duplicate basename: {e}"));
        assert_eq!(path_qualified["file"], json!("nested/Model-Q4.GGUF"), "{path_qualified}");

        // No file named keeps the ordinary recommendation (and explicit exact hit still chooses its own file).
        write("local/recommend", "a-Q4_K_M.gguf", 8);
        write("local/recommend", "b-Q8_0.gguf", 9);
        let recommended = plan(&state, &handle, req("local/recommend", None)).await.expect("unspecified file keeps normal recommendation");
        assert_eq!(recommended["file"], json!("a-Q4_K_M.gguf"), "{recommended}");
        let explicit_b = plan(&state, &handle, req("local/recommend", Some("b-Q8_0.gguf"))).await.expect("explicit file still plans");
        assert_eq!(explicit_b["file"], json!("b-Q8_0.gguf"), "{explicit_b}");

        // #364 exact split shard hit without a row id keeps resolving the listed first shard.
        let split_dir = root.join("models/local/split/imported");
        std::fs::create_dir_all(&split_dir).unwrap();
        std::fs::write(split_dir.join("set-00001-of-00002.gguf"), plan_split_part(0, 2, 1)).unwrap();
        std::fs::write(split_dir.join("set-00002-of-00002.gguf"), plan_split_part(1, 2, 2)).unwrap();
        let split = plan(&state, &handle, req("local/split", Some("set-00001-of-00002.gguf"))).await.expect("exact split shard plans");
        assert_eq!(split["file"], json!("set-00001-of-00002.gguf"), "{split}");
    }

    /// A local Prepare selection whose exact row names a downloader-renamed first shard must plan
    /// through the plain-name-first split mapping when the canonical copy is present and identical.
    /// The selected row id survives; a missing later shard refuses; an adopted plan binds every live
    /// shard by name, size and SHA-256 and refuses a later-shard replacement before start.
    #[tokio::test]
    async fn local_prepare_renamed_first_shard_with_identical_canonical_copy_plans_and_binds_all_shards() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let state = Arc::new(App::for_test(&d.path().join("profile")));
        state.settings.lock().unwrap().active_library = Some(root.clone());
        let handle = exact_llama_handle(&state);
        let repo = "local/SplitRenamedFirst";
        let dir = root.join("models").join(repo).join("imported");
        let canonical = dir.join("m-00001-of-00002.gguf");
        let renamed_rel = "m-00001-of-00002-2.gguf";
        let renamed = dir.join(renamed_rel);
        let second = dir.join("m-00002-of-00002.gguf");
        let first_bytes = plan_split_part(0, 2, 1);
        let second_bytes = plan_split_part(1, 2, 2);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&canonical, &first_bytes).unwrap();
        std::fs::write(&renamed, &first_bytes).unwrap();
        std::fs::write(&second, &second_bytes).unwrap();
        let id = format!("{repo}/imported/{renamed_rel}");
        let req = || PlanReq {
            repo: repo.into(), file: Some(renamed_rel.into()), engine: Some("llama_cpp".into()),
            library_root: Some(root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id: Some(id.clone()), download_projector: false,
        };

        // Exact local row + id resolves the canonical first shard the engine pairs, keeping the selected row.
        let exact = resolve_exact_plan_row(&root, repo, renamed_rel, &id).expect("the exact local renamed first shard plans");
        assert_eq!(exact, (renamed_rel.to_string(), id.clone()));
        let pj = plan(&state, &handle, req()).await
            .unwrap_or_else(|e| panic!("local Prepare accepts the renamed first shard with an identical canonical copy: {e}"));
        assert_eq!(pj["file"], json!(renamed_rel), "{pj}");
        assert_eq!(pj["repo"], json!(repo), "{pj}");
        assert!(pj["ok"].as_bool().unwrap_or(false), "{pj}");
        let stored = state.plans.lock().unwrap().get(pj["id"].as_str().expect("plan id")).cloned().expect("stored plan");
        assert_eq!(stored.file_label, renamed_rel);
        assert_eq!(stored.json["file"], json!(renamed_rel));

        // Missing later shard and differing canonical bytes are refused, never mapped to a near/other file.
        std::fs::remove_file(&second).unwrap();
        assert!(plan(&state, &handle, req()).await.is_err(), "an incomplete split must refuse");
        std::fs::write(&second, &second_bytes).unwrap();
        let mut changed = first_bytes.clone();
        *changed.last_mut().unwrap() ^= 0x55;
        std::fs::write(&canonical, &changed).unwrap();
        assert!(plan(&state, &handle, req()).await.is_err(), "differing canonical bytes must refuse, never substitute");
        std::fs::write(&canonical, &first_bytes).unwrap();

        // A saved split instance for the renamed row adopts only after the row and all shards are bound.
        let total = (first_bytes.len() + second_bytes.len()) as u64;
        let sha = plinth_core::hash::sha256_file(&renamed).unwrap().0;
        put_saved_instance_for_test(&root, "renamed-split", &id, renamed_rel, total, Some(&sha));
        assert!(super::super::instance_adopt::find_for_row(&root, &id, Some(total), Some(&sha)).is_some(), "the saved instance matches its exact renamed row");
        let adopt = plan(&state, &handle, req()).await.expect("local Prepare adopts the saved renamed split instance");
        assert_eq!(adopt["adopt_instance"], json!(true), "{adopt}");
        assert_eq!(adopt["adopt_library_id"], json!(id), "{adopt}");
        let approved = adopt["adopt_shards"].as_array().cloned().expect("all shards are approved");
        assert_eq!(approved.len(), 2, "both split shards are bound: {approved:?}");
        assert_eq!(approved[0]["file"], json!("m-00001-of-00002.gguf"));
        assert_eq!(approved[1]["file"], json!("m-00002-of-00002.gguf"));
        assert_eq!(approved[1]["sha256"], json!(plinth_core::hash::sha256_file(&second).unwrap().0));
        assert!(verify_plan_shards(&root, &id, &approved).await, "the unchanged split verifies");

        // Replacing the later shard with equal-length bytes invalidates the stored approval.
        let mut replaced = second_bytes.clone();
        *replaced.last_mut().unwrap() ^= 0x55;
        std::fs::write(&second, &replaced).unwrap();
        assert!(!verify_plan_shards(&root, &id, &approved).await, "replaced later shard must not reuse the approval");
        let fresh_sel = super::super::instance_adopt::resolve_selection_row_with_id(&root, repo, None, renamed_rel, Some(&id)).expect("the exact renamed row still resolves for a fresh snapshot");
        let fresh = snapshot_adopt_shards(&root, &fresh_sel).await.expect("a fresh plan binds current shard bytes");
        assert!(verify_plan_shards(&root, &id, &fresh).await, "the old approval stays refused while a fresh one matches new bytes");
        assert!(super::super::instance_adopt::resolve_selection_row_with_id(&root, repo, None, renamed_rel, Some(&id)).is_some(), "the exact selected row id is preserved");
    }

    /// Finding 1: a local llama.cpp Prepare plan must retain the exact selected row id and the
    /// actual engine-paired shard paths/digests. Replacing the canonical copy beside a selected
    /// renamed first shard after the plan must not let the old approval load different bytes:
    /// the exact row id refuses, and reopening the selected row fresh refuses too.
    #[tokio::test]
    async fn local_prepare_plan_binds_exact_row_and_actual_shard_identity_against_post_plan_change() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let state = Arc::new(App::for_test(&d.path().join("profile")));
        state.settings.lock().unwrap().active_library = Some(root.clone());
        let handle = exact_llama_handle(&state);
        let repo = "local/LocalBinding";
        let dir = root.join("models").join(repo).join("imported");
        std::fs::create_dir_all(&dir).unwrap();
        let canonical = dir.join("m-00001-of-00002.gguf");
        let renamed_rel = "m-00001-of-00002-2.gguf";
        let renamed = dir.join(renamed_rel);
        let second = dir.join("m-00002-of-00002.gguf");
        let first_bytes = plan_split_part(0, 2, 1);
        let second_bytes = plan_split_part(1, 2, 2);
        std::fs::write(&canonical, &first_bytes).unwrap();
        std::fs::write(&renamed, &first_bytes).unwrap();
        std::fs::write(&second, &second_bytes).unwrap();
        let id = format!("{repo}/imported/{renamed_rel}");
        let req = PlanReq {
            repo: repo.into(), file: Some(renamed_rel.into()), engine: Some("llama_cpp".into()),
            library_root: Some(root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id: Some(id.clone()), download_projector: false,
        };
        let pj = plan(&state, &handle, req).await.expect("local Prepare plans the exact renamed row");
        assert_eq!(pj["file"], json!(renamed_rel), "{pj}");
        assert_eq!(pj["library_id"], json!(id), "the exact selected row id must survive in the plan: {pj}");
        assert_eq!(pj["source_exact_row"], json!(true), "{pj}");
        let first_sha = plinth_core::hash::sha256_file(&canonical).unwrap().0;
        let second_sha = plinth_core::hash::sha256_file(&second).unwrap().0;
        assert_eq!(pj["resolved_sha256"], json!(first_sha), "the plan records the actual loaded first-shard digest: {pj}");
        assert_eq!(path_of(&pj["resolved_path"]).canonicalize().unwrap(), canonical.canonicalize().unwrap(), "the plan records the actual canonical path the engine pairs");
        let resolved = pj["resolved_shards"].as_array().cloned().expect("actual paired shard identity is recorded");
        assert_eq!(resolved.len(), 2, "{resolved:?}");
        assert_eq!(resolved[0]["file"], json!("m-00001-of-00002.gguf"));
        assert_eq!(resolved[0]["sha256"], json!(first_sha));
        assert_eq!(resolved[1]["file"], json!("m-00002-of-00002.gguf"));
        assert_eq!(resolved[1]["sha256"], json!(second_sha));
        let stored = state.plans.lock().unwrap().get(pj["id"].as_str().unwrap()).cloned().expect("stored plan");
        assert_eq!(stored.json["library_id"], json!(id));
        verify_resolved_plan_shards(&root, repo, &stored).await.expect("the unchanged plan binding verifies");

        // Replace the canonical copy with different valid same-size bytes after the plan.
        let changed = plan_split_part(0, 2, 9);
        assert_eq!(changed.len(), first_bytes.len());
        std::fs::write(&canonical, &changed).unwrap();
        let changed_sha = plinth_core::hash::sha256_file(&canonical).unwrap().0;
        assert_ne!(changed_sha, first_sha);
        assert!(resolve_exact_plan_row(&root, repo, renamed_rel, &id).is_none(), "Fresh exact-row resolution refuses changed canonical bytes");
        verify_resolved_plan_shards(&root, repo, &stored).await.expect_err("the old approval refuses changed canonical bytes before start");
        // The old no-id path would load the changed canonical file: that is the substitution fixed here.
        let (_, old_path) = super::super::library::resolve_choice(&root, repo, None, renamed_rel, None);
        let old_loaded = plinth_engines::ModelFiles::from_gguf(&old_path.expect("old no-id lookup resolves the renamed filename")).unwrap();
        assert_eq!(old_loaded.shards[0].canonicalize().unwrap(), canonical.canonicalize().unwrap());
        assert_eq!(plinth_core::hash::sha256_file(&old_loaded.shards[0]).unwrap().0, changed_sha, "the dropped-id path would load the changed canonical bytes");

        // Restore bytes: the same approval verifies again. A changed later shard is also refused.
        std::fs::write(&canonical, &first_bytes).unwrap();
        verify_resolved_plan_shards(&root, repo, &stored).await.expect("restored approved bytes verify");
        let mut replaced_second = second_bytes.clone();
        *replaced_second.last_mut().unwrap() ^= 0x55;
        std::fs::write(&second, &replaced_second).unwrap();
        verify_resolved_plan_shards(&root, repo, &stored).await.expect_err("a changed later shard refuses the old approval");
        std::fs::write(&second, &second_bytes).unwrap();
        verify_resolved_plan_shards(&root, repo, &stored).await.expect("restored shards verify again");
    }

    fn path_of(v: &Value) -> PathBuf {
        PathBuf::from(v.as_str().unwrap_or_else(|| panic!("expected a path string: {v}")))
    }

    /// Finding 1 end to end: with a healthy adopted beta serving over real loopback HTTP, a local
    /// Prepare plan whose canonical copy changes after approval must refuse at launch with
    /// `plan_input_changed` before calling start; beta keeps its process, port, lock, route and answer.
    #[tokio::test(flavor = "multi_thread")]
    async fn local_prepare_post_plan_canonical_change_keeps_healthy_beta_serving() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, _id_a, id_b) = desktop_start_rig(&t).await;
        let matched_b = match_instance_for(&lib.root(), "local/beta", "beta.gguf", None, Some(&id_b)).await.expect("beta matches");
        start_adopted_inner(&app, None, &matched_b, None).await.expect("healthy beta starts adopted");
        let runner_b = inst.registry.runner_handle("beta").await.unwrap();
        let beta_pid = runner_b.view().pid.expect("beta pid");
        let beta_port = runner_b.view().port.expect("beta port");
        let beta_model = lib.root().join("models").join(id_b.replace('/', std::path::MAIN_SEPARATOR_STR));
        let gw_port = host.gateway.addr().port();
        assert!(plinth_engines::job::process_alive(beta_pid));
        assert!(std::net::TcpListener::bind(("127.0.0.1", beta_port)).is_err());
        assert!(plinth_engines::mtp::maintenance_lock(&beta_model).is_err());
        let before = v1_chat(gw_port, "beta").await;
        assert_eq!(before.0, 200, "healthy beta answers before the changed plan");
        assert!(before.1.contains("answer from beta"));

        let repo = "local/LocalPrepareChange";
        let dir = lib.root().join("models").join(repo).join("imported");
        std::fs::create_dir_all(&dir).unwrap();
        let canonical = dir.join("m-00001-of-00002.gguf");
        let renamed_rel = "m-00001-of-00002-2.gguf";
        let renamed = dir.join(renamed_rel);
        let second = dir.join("m-00002-of-00002.gguf");
        let first_bytes = plan_split_part(0, 2, 1);
        let second_bytes = plan_split_part(1, 2, 2);
        std::fs::write(&canonical, &first_bytes).unwrap();
        std::fs::write(&renamed, &first_bytes).unwrap();
        std::fs::write(&second, &second_bytes).unwrap();
        let id = format!("{repo}/imported/{renamed_rel}");
        let handle = exact_llama_handle(&app);
        let req = PlanReq {
            repo: repo.into(), file: Some(renamed_rel.into()), engine: Some("llama_cpp".into()),
            library_root: Some(lib.root().to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id: Some(id.clone()), download_projector: false,
        };
        let pj = plan(&app, &handle, req).await.expect("local exact row plans against healthy beta");
        assert_eq!(pj["library_id"], json!(id));
        assert_eq!(pj["resolved_shards"].as_array().map(Vec::len), Some(2));
        let stored = app.plans.lock().unwrap().get(pj["id"].as_str().unwrap()).cloned().expect("stored plan");
        // Change the canonical copy after the plan was approved, then let Prepare run.
        let mut changed = first_bytes.clone();
        *changed.last_mut().unwrap() ^= 0x55;
        std::fs::write(&canonical, &changed).unwrap();
        verify_resolved_plan_shards(&lib.root(), repo, &stored).await.expect_err("the changed plan needs re-confirmation");
        run(app.clone(), handle.clone(), "local-plan-change".into(), stored, "prepare_and_start".into(), Arc::new(TaskCtl::default())).await;

        let after = v1_chat(gw_port, "beta").await;
        let summary = format!("beta_pid={beta_pid} beta_port={beta_port} running={:?} backend={:?} http={} body={}", host.running().map(|r| r.alias.clone()), host.gateway.backend().map(|b| b.port), after.0, after.1);
        assert!(plinth_engines::job::process_alive(beta_pid), "healthy beta child stayed alive: {summary}");
        assert!(std::net::TcpListener::bind(("127.0.0.1", beta_port)).is_err(), "healthy beta port stayed bound: {summary}");
        assert!(plinth_engines::mtp::maintenance_lock(&beta_model).is_err(), "healthy beta kept its model lock: {summary}");
        assert_eq!(host.running().map(|r| r.alias.clone()), Some("beta".to_string()), "host still publishes beta: {summary}");
        assert_eq!(host.gateway.backend().map(|b| b.port), Some(beta_port), "gateway route still beta: {summary}");
        assert_eq!(after.0, 200, "loopback HTTP still serves beta: {summary}");
        assert!(after.1.contains("answer from beta"), "loopback answer came from beta: {summary}");

        {
            let _gate = app.switch_gate.lock().await;
            engine::stop_instance_locked_inner(&app, None).await.expect("beta stops cleanly");
        }
        let _ = crate::real::cmds::instances_stop_inner(&app, None, "beta").await;
        let _ = super::super::instances::stop(&inst, "beta").await;
        let _ = host.stop().await;
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while plinth_engines::job::process_alive(beta_pid)
            || plinth_engines::mtp::maintenance_lock(&beta_model).is_err()
            || !port_free(beta_port)
        {
            assert!(
                std::time::Instant::now() < deadline,
                "beta cleanup did not finish: alive={} lock_held={} port_free={}",
                plinth_engines::job::process_alive(beta_pid),
                plinth_engines::mtp::maintenance_lock(&beta_model).is_err(),
                port_free(beta_port),
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    struct CaseProbe {
        path: PathBuf,
        _temp: Option<tempfile::TempDir>,
    }
    impl Drop for CaseProbe {
        fn drop(&mut self) {
            if self._temp.is_none() {
                let _ = std::fs::remove_dir_all(&self.path);
            }
        }
    }
    fn case_sensitive_probe(tag: &str) -> Option<CaseProbe> {
        if let Some(base) = std::env::var_os("PLINTH_TEST_CASE_DIR") {
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let path = PathBuf::from(base).join(format!("plinth-368-fix6-{tag}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&path).ok()?;
            return Some(CaseProbe { path, _temp: None });
        }
        if cfg!(windows) {
            return None;
        }
        let temp = tempfile::tempdir().ok()?;
        let path = temp.path().join("probe");
        std::fs::create_dir_all(&path).ok()?;
        Some(CaseProbe { path, _temp: Some(temp) })
    }

    /// Finding 2 (WSL Linux ext4 / PLINTH_TEST_CASE_DIR): when a later shard has `.gguf`/`.GGUF`/
    /// renamed candidates in the same directory with different bytes on a case-sensitive volume,
    /// Prepare's approved shard snapshot must select slice-by-slice exactly what ModelFiles::from_gguf
    /// selects. Covers plain-lowercase precedence, extension-case before renamed, uppercase-only legal,
    /// ambiguity refusal, tampering after approval, selected-row cross-case refusal and #356 AllowMissingLast.
    #[tokio::test]
    async fn case_sensitive_later_shard_approval_and_engine_select_the_same_files_per_slice() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let Some(probe) = case_sensitive_probe("slices") else { return };
        let root = probe.path.join("lib");
        let state = Arc::new(App::for_test(&probe.path.join("profile")));
        state.settings.lock().unwrap().active_library = Some(root.clone());
        let handle = exact_llama_handle(&state);
        let repo = "local/CaseSlice";
        let dir = root.join("models").join(repo).join("imported");
        std::fs::create_dir_all(&dir).unwrap();
        // Win32 paths (for example WSL UNC shares) can fold case on write even when the ext4 volume
        // beneath is case-sensitive. This test needs a real case-sensitive filesystem (native Linux
        // ext4 in WSL), so skip only where the filesystem itself folds the two probe writes.
        let probe_lower = dir.join("probe-case.gguf");
        let probe_upper = dir.join("probe-case.GGUF");
        std::fs::write(&probe_lower, b"lower").unwrap();
        std::fs::write(&probe_upper, b"upper").unwrap();
        let case_sensitive = std::fs::read(&probe_lower).ok().as_deref() == Some(b"lower".as_slice())
            && std::fs::read(&probe_upper).ok().as_deref() == Some(b"upper".as_slice());
        let _ = std::fs::remove_file(&probe_lower);
        let _ = std::fs::remove_file(&probe_upper);
        if !case_sensitive {
            eprintln!("skipping case-sensitive slice test: this filesystem/path folds case on write");
            return;
        }
        let first_rel = "m-00001-of-00002.gguf";
        let first = dir.join(first_rel);
        let lower_rel = "m-00002-of-00002.gguf";
        let upper_rel = "m-00002-of-00002.GGUF";
        let renamed_rel = "m-00002-of-00002-2.gguf";
        let first_bytes = plan_split_part(0, 2, 1);
        let lower_bytes = plan_split_part(1, 2, 2);
        let upper_bytes = plan_split_part(1, 2, 3);
        let renamed_bytes = plan_split_part(1, 2, 4);
        assert_ne!(lower_bytes, upper_bytes);
        assert_ne!(upper_bytes, renamed_bytes);
        std::fs::write(&first, &first_bytes).unwrap();
        std::fs::write(dir.join(lower_rel), &lower_bytes).unwrap();
        std::fs::write(dir.join(upper_rel), &upper_bytes).unwrap();
        let id = format!("{repo}/imported/{first_rel}");
        let first_sha = plinth_core::hash::sha256_file(&first).unwrap().0;
        let lower_sha = plinth_core::hash::sha256_file(&dir.join(lower_rel)).unwrap().0;
        let upper_sha = plinth_core::hash::sha256_file(&dir.join(upper_rel)).unwrap().0;

        // A: plain lowercase `.gguf` wins over `.GGUF` with different bytes for both engine and approval.
        let opened = plinth_engines::ModelFiles::from_gguf(&first).unwrap();
        assert_eq!(opened.shards, vec![first.clone(), dir.join(lower_rel)], "engine prefers the plain lowercase slice");
        let sel = super::super::instance_adopt::resolve_selection_row_with_id(&root, repo, None, first_rel, Some(&id)).expect("row resolves");
        let paths = super::super::instance_adopt::row_shard_paths(&sel).expect("approval resolves shards");
        let engine_names: Vec<String> = opened.shards.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(paths.iter().map(|(f, _)| f.clone()).collect::<Vec<_>>(), engine_names, "approval matches engine slice-by-slice (plain lowercase)");
        assert_eq!(paths[1].1, dir.join(lower_rel));
        let snapshot = snapshot_adopt_shards(&root, &sel).await.expect("snapshot binds all shards");
        assert_eq!(snapshot.len(), 2);
        assert_eq!(snapshot[1]["file"], json!(lower_rel));
        assert_eq!(snapshot[1]["sha256"], json!(lower_sha), "approval hashes the engine-selected lowercase slice, not .GGUF");
        assert_ne!(snapshot[1]["sha256"], json!(upper_sha));
        assert_eq!(super::super::instance_adopt::row_total_bytes(&sel), Some((first_bytes.len() + lower_bytes.len()) as u64));

        // B: with no lowercase plain, the unrenamed `.GGUF` variant wins before a renamed `-2.gguf`
        // copy with different bytes. Prepare must approve `.GGUF`, exactly like the engine.
        std::fs::remove_file(dir.join(lower_rel)).unwrap();
        std::fs::write(dir.join(renamed_rel), &renamed_bytes).unwrap();
        let opened = plinth_engines::ModelFiles::from_gguf(&first).unwrap();
        assert_eq!(opened.shards, vec![first.clone(), dir.join(upper_rel)], "engine prefers unrenamed .GGUF over renamed .gguf");
        let sel = super::super::instance_adopt::resolve_selection_row_with_id(&root, repo, None, first_rel, Some(&id)).expect("row resolves with a renamed later shard beside .GGUF");
        let paths = super::super::instance_adopt::row_shard_paths(&sel).expect("approval resolves the same .GGUF slice");
        assert_eq!(paths[1].0, upper_rel, "approval must not pick the renamed copy while the engine selects .GGUF");
        assert_eq!(paths[1].1, dir.join(upper_rel));
        let snapshot = snapshot_adopt_shards(&root, &sel).await.expect("snapshot binds all shards");
        assert_eq!(snapshot[1]["sha256"], json!(upper_sha));
        put_saved_instance_for_test(&root, "case-slice", &id, first_rel, (first_bytes.len() + upper_bytes.len()) as u64, Some(&first_sha));
        let req = || PlanReq {
            repo: repo.into(), file: Some(first_rel.into()), engine: Some("llama_cpp".into()),
            library_root: Some(root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id: Some(id.clone()), download_projector: false,
        };
        let adopt = plan(&state, &handle, req()).await.expect("local Prepare plans adoption on the case-sensitive volume");
        assert_eq!(adopt["adopt_instance"], json!(true), "{adopt}");
        let approved = adopt["adopt_shards"].as_array().cloned().expect("all shards approved");
        assert_eq!(approved.len(), 2);
        assert_eq!(approved[1]["file"], json!(upper_rel));
        assert_eq!(approved[1]["sha256"], json!(upper_sha));
        assert_eq!(approved[1]["sha256"], json!(plinth_core::hash::sha256_file(&opened.shards[1]).unwrap().0));
        assert!(verify_plan_shards(&root, &id, &approved).await, "the approved set matches the engine-selected files");

        // Tamper the approved `.GGUF` slice with equal-length bytes: the old approval must refuse;
        // the renamed `-2.gguf` decoy stays untouched and is never substituted.
        let mut tampered = upper_bytes.clone();
        *tampered.last_mut().unwrap() ^= 0x55;
        std::fs::write(dir.join(upper_rel), &tampered).unwrap();
        assert!(!verify_plan_shards(&root, &id, &approved).await, "tampered approved slice refuses before start");
        std::fs::write(dir.join(upper_rel), &upper_bytes).unwrap();
        assert!(verify_plan_shards(&root, &id, &approved).await, "restored slice verifies");

        // C: uppercase-only later shard is legal; approval and engine both pick `.GGUF`.
        std::fs::remove_file(dir.join(renamed_rel)).unwrap();
        let opened = plinth_engines::ModelFiles::from_gguf(&first).unwrap();
        assert_eq!(opened.shards, vec![first.clone(), dir.join(upper_rel)]);
        let sel = super::super::instance_adopt::resolve_selection_row_with_id(&root, repo, None, first_rel, Some(&id)).expect("uppercase-only row resolves");
        let paths = super::super::instance_adopt::row_shard_paths(&sel).expect("uppercase-only approval resolves");
        assert_eq!(paths[1], (upper_rel.to_string(), dir.join(upper_rel)));
        let adopt = plan(&state, &handle, req()).await.expect("uppercase-only adoption plans");
        assert_eq!(adopt["adopt_shards"][1]["file"], json!(upper_rel), "{adopt}");
        assert_eq!(adopt["adopt_shards"][1]["sha256"], json!(upper_sha));

        // D: two extension-case variants with no plain lowercase are ambiguous: engine refuses,
        // approval has no shard set, and the exact row does not plan an adoption.
        std::fs::write(dir.join("m-00002-of-00002.Gguf"), &renamed_bytes).unwrap();
        assert!(matches!(plinth_engines::ModelFiles::from_gguf(&first), Err(plinth_engines::Error::ShardMissing { .. })), "ambiguous variants refuse in the engine");
        let sel = super::super::instance_adopt::resolve_selection_row_with_id(&root, repo, None, first_rel, Some(&id));
        assert!(sel.is_none() || super::super::instance_adopt::row_shard_paths(&sel.unwrap()).is_none(), "ambiguous variants refuse in approval");
        assert!(plan(&state, &handle, req()).await.is_err(), "Prepare refuses the ambiguous split instead of approving one variant");
        std::fs::remove_file(dir.join("m-00002-of-00002.Gguf")).unwrap();

        // E: selected row id naming the uppercase `first` while a lowercase first exists must be
        // refused by the exact-row resolver, never silently cross-case to the lowercase bytes.
        let other = "local/CaseFirst";
        let odir = root.join("models").join(other).join("imported");
        std::fs::create_dir_all(&odir).unwrap();
        std::fs::write(odir.join("m-00001-of-00002.gguf"), &first_bytes).unwrap();
        std::fs::write(odir.join("m-00001-of-00002.GGUF"), &plan_split_part(0, 2, 7)).unwrap();
        std::fs::write(odir.join("m-00002-of-00002.gguf"), &lower_bytes).unwrap();
        let upper_first_id = format!("{other}/imported/m-00001-of-00002.GGUF");
        let upper_sel = super::super::instance_adopt::resolve_selection_row_with_id(&root, other, None, "m-00001-of-00002.GGUF", Some(&upper_first_id));
        assert!(upper_sel.is_none() || super::super::instance_adopt::row_shard_paths(&upper_sel.unwrap()).is_none(), "selected uppercase first is not silently mapped to lowercase bytes");

        // F: #356 explicit-PLE AllowMissingLast still resolves the present parts (including a unique
        // uppercase `.GGUF` later slice), and a physical uppercase last slice blocks the missing-last route.
        let ple_repo = "local/CasePle";
        let pdir = root.join("models").join(ple_repo).join("imported");
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::write(pdir.join("set-00001-of-00003.gguf"), &plan_split_part(0, 3, 1)).unwrap();
        std::fs::write(pdir.join("set-00002-of-00003.GGUF"), &plan_split_part(1, 3, 2)).unwrap();
        let ple_id = format!("{ple_repo}/imported/set-00001-of-00003.gguf");
        assert!(super::super::library::resolve_listed_model_file(&root, ple_repo, None, "set-00001-of-00003.gguf", &ple_id, super::super::library::ShardCheck::CachedOrFresh).is_none(), "strict keeps refusing the missing last piece");
        let allow = super::super::library::resolve_listed_model_file_allowing_missing_last(&root, ple_repo, None, "set-00001-of-00003.gguf", &ple_id, super::super::library::ShardCheck::CachedOrFresh)
            .expect("uppercase second slice resolves on the explicit-PLE missing-last route");
        assert_eq!(allow.file, "set-00001-of-00003.gguf");
        std::fs::write(pdir.join("set-00003-of-00003.GGUF"), &plan_split_part(2, 3, 3)).unwrap();
        assert!(super::super::library::split_part_exists(&pdir, "set", 3, 3), "a physical uppercase last slice is present and is not treated as absent");
        let complete = super::super::library::resolve_listed_model_file_allowing_missing_last(&root, ple_repo, None, "set-00001-of-00003.gguf", &ple_id, super::super::library::ShardCheck::CachedOrFresh)
            .expect("a physical uppercase last slice resolves as the complete split, never as a missing PLE piece");
        assert_eq!(complete.path, pdir.join("set-00001-of-00003.gguf"));
        assert!(super::super::library::resolve_listed_model_file(&root, ple_repo, None, "set-00001-of-00003.gguf", &ple_id, super::super::library::ShardCheck::CachedOrFresh).is_some(), "strict also resolves the completed uppercase split");
    }

    /// Independent regression for Codex thread r4973770282 (P1): a healthy adopted beta serves over
    /// real loopback HTTP; a local Prepare plan approved canonical first-shard bytes. Pause while
    /// the desktop start waits for the host operation lock (switch.requested), replace the
    /// canonical first shard with valid same-length bytes AND restore its old modification time,
    /// then let it proceed. The exact shard approval must be checked under the host operation lock
    /// before beta is stopped; the changed content (not only size/mtime) must refuse and beta must
    /// keep its process, port, model lock, route and loopback answer.
    struct LocalP1Rig {
        app: Arc<App>,
        lib: plinth_engines::Library,
        inst: Arc<crate::real::instances::Instances>,
        host: Arc<plinth_engines::host::EngineHost>,
        handle: tauri::AppHandle,
        id: String,
        stored: PlanRec,
        canonical: PathBuf,
        renamed: PathBuf,
        second: PathBuf,
        beta_pid: u32,
        beta_port: u16,
        beta_model: PathBuf,
        gw_port: u16,
    }

    async fn local_p1_rig(t: &tempfile::TempDir, repo: &str) -> LocalP1Rig {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let (app, lib, inst, host, _id_a, id_b) = desktop_start_rig(t).await;
        let build_dir = lib.root().join("engines/llama_cpp/b12971-cpu");
        std::fs::create_dir_all(&build_dir).unwrap();
        let helper = plinth_engines::contract::fake::helper_executable();
        let server_name = format!("llama-server{}", std::env::consts::EXE_SUFFIX);
        std::fs::copy(&helper, build_dir.join(server_name)).expect("copy fake llama server");
        std::fs::write(build_dir.join("engine.json"), serde_json::to_vec(&json!({
            "engine": "llama_cpp", "version": "b12971", "backend": "cpu", "commit": null, "mode": "downloaded",
            "external_dir": null, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })).unwrap()).unwrap();
        let matched_b = match_instance_for(&lib.root(), "local/beta", "beta.gguf", None, Some(&id_b)).await.expect("beta matches");
        start_adopted_inner(&app, None, &matched_b, None).await.expect("healthy beta starts adopted");
        let runner_b = inst.registry.runner_handle("beta").await.unwrap();
        let beta_pid = runner_b.view().pid.expect("beta pid");
        let beta_port = runner_b.view().port.expect("beta port");
        let beta_model = lib.root().join("models").join(id_b.replace('/', std::path::MAIN_SEPARATOR_STR));
        let gw_port = host.gateway.addr().port();
        let before = v1_chat(gw_port, "beta").await;
        assert_eq!(before.0, 200, "healthy beta answers before the race");
        assert!(before.1.contains("answer from beta"));

        let dir = lib.root().join("models").join(repo).join("imported");
        std::fs::create_dir_all(&dir).unwrap();
        let canonical = dir.join("m-00001-of-00002.gguf");
        let renamed_rel = "m-00001-of-00002-2.gguf";
        let renamed = dir.join(renamed_rel);
        let second = dir.join("m-00002-of-00002.gguf");
        let first_bytes = plan_split_part(0, 2, 1);
        let second_bytes = plan_split_part(1, 2, 2);
        std::fs::write(&canonical, &first_bytes).unwrap();
        std::fs::write(&renamed, &first_bytes).unwrap();
        std::fs::write(&second, &second_bytes).unwrap();
        let id = format!("{repo}/imported/{renamed_rel}");
        let handle = exact_llama_handle(&app);
        let req = PlanReq {
            repo: repo.into(), file: Some(renamed_rel.into()), engine: Some("llama_cpp".into()),
            library_root: Some(lib.root().to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id: Some(id.clone()), download_projector: false,
        };
        let pj = plan(&app, &handle, req).await.expect("local exact row plans against healthy beta");
        assert_eq!(pj["library_id"], json!(id));
        assert_eq!(pj["resolved_shards"].as_array().map(Vec::len), Some(2));
        let stored = app.plans.lock().unwrap().get(pj["id"].as_str().unwrap()).cloned().expect("stored plan");
        LocalP1Rig { app, lib, inst, host, handle, id, stored, canonical, renamed, second, beta_pid, beta_port, beta_model, gw_port }
    }

    fn padded_split_part(no: u32, count: u32, fill: u8, len: usize) -> Vec<u8> {
        let mut b = plan_split_part(no, count, fill);
        assert!(b.len() <= len, "GGUF header {} bytes fits in {}", b.len(), len);
        b.resize(len, 0);
        b
    }

    async fn large_local_p1_rig(t: &tempfile::TempDir, repo: &str, part_len: usize) -> LocalP1Rig {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let (app, lib, inst, host, _id_a, id_b) = desktop_start_rig(t).await;
        let build_dir = lib.root().join("engines/llama_cpp/b12971-cpu");
        std::fs::create_dir_all(&build_dir).unwrap();
        let helper = plinth_engines::contract::fake::helper_executable();
        let server_name = format!("llama-server{}", std::env::consts::EXE_SUFFIX);
        std::fs::copy(&helper, build_dir.join(server_name)).expect("copy fake llama server");
        std::fs::write(build_dir.join("engine.json"), serde_json::to_vec(&json!({
            "engine": "llama_cpp", "version": "b12971", "backend": "cpu", "commit": null, "mode": "downloaded",
            "external_dir": null, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })).unwrap()).unwrap();
        let matched_b = match_instance_for(&lib.root(), "local/beta", "beta.gguf", None, Some(&id_b)).await.expect("beta matches");
        start_adopted_inner(&app, None, &matched_b, None).await.expect("healthy beta starts adopted");
        let runner_b = inst.registry.runner_handle("beta").await.unwrap();
        let beta_pid = runner_b.view().pid.expect("beta pid");
        let beta_port = runner_b.view().port.expect("beta port");
        let beta_model = lib.root().join("models").join(id_b.replace('/', std::path::MAIN_SEPARATOR_STR));
        let gw_port = host.gateway.addr().port();
        let before = v1_chat(gw_port, "beta").await;
        assert_eq!(before.0, 200, "healthy beta answers before the race");
        assert!(before.1.contains("answer from beta"));

        let dir = lib.root().join("models").join(repo).join("imported");
        std::fs::create_dir_all(&dir).unwrap();
        let canonical = dir.join("m-00001-of-00002.gguf");
        let renamed_rel = "m-00001-of-00002-2.gguf";
        let renamed = dir.join(renamed_rel);
        let second = dir.join("m-00002-of-00002.gguf");
        let first_bytes = padded_split_part(0, 2, 1, part_len);
        let second_bytes = padded_split_part(1, 2, 2, part_len);
        std::fs::write(&canonical, &first_bytes).unwrap();
        std::fs::write(&renamed, &first_bytes).unwrap();
        std::fs::write(&second, &second_bytes).unwrap();
        let id = format!("{repo}/imported/{renamed_rel}");
        let handle = exact_llama_handle(&app);
        let req = PlanReq {
            repo: repo.into(), file: Some(renamed_rel.into()), engine: Some("llama_cpp".into()),
            library_root: Some(lib.root().to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id: Some(id.clone()), download_projector: false,
        };
        let pj = plan(&app, &handle, req).await.expect("local exact row plans against healthy beta");
        assert_eq!(pj["library_id"], json!(id));
        assert_eq!(pj["resolved_shards"].as_array().map(Vec::len), Some(2));
        let stored = app.plans.lock().unwrap().get(pj["id"].as_str().unwrap()).cloned().expect("stored plan");
        LocalP1Rig { app, lib, inst, host, handle, id, stored, canonical, renamed, second, beta_pid, beta_port, beta_model, gw_port }
    }

    fn spawn_prepare(rig: &LocalP1Rig, name: &str) -> tokio::task::JoinHandle<()> {
        let (app, handle, stored, name) = (rig.app.clone(), rig.handle.clone(), rig.stored.clone(), name.to_string());
        tokio::spawn(async move {
            run(app, handle, name, stored, "prepare_and_start".into(), Arc::new(TaskCtl::default())).await;
        })
    }

    fn assert_local_p1_beta_still_serves(rig: &LocalP1Rig, summary: &str) {
        let running = rig.host.running();
        let backend = rig.host.gateway.backend().map(|b| b.port);
        assert!(plinth_engines::job::process_alive(rig.beta_pid), "healthy beta process stayed alive: {summary}");
        assert!(!port_free(rig.beta_port), "healthy beta port stayed bound: {summary}");
        assert!(plinth_engines::mtp::maintenance_lock(&rig.beta_model).is_err(), "healthy beta kept its model lock: {summary}");
        assert_eq!(running.as_ref().map(|r| r.alias.clone()), Some("beta".to_string()), "host still publishes beta: {summary}");
        assert_eq!(backend, Some(rig.beta_port), "gateway still routes beta: {summary}");
    }

    async fn cleanup_local_p1(rig: &LocalP1Rig) {
        let _ = crate::real::cmds::instances_stop_inner(&rig.app, None, "beta").await;
        let _ = rig.host.stop().await;
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while (plinth_engines::job::process_alive(rig.beta_pid)
            || !port_free(rig.beta_port)
            || plinth_engines::mtp::maintenance_lock(&rig.beta_model).is_err())
            && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn codex_p1_first_shard_same_size_same_mtime_change_while_waiting_for_host_lock_keeps_beta_serving() {
        let t = tempfile::tempdir().unwrap();
        let rig = local_p1_rig(&t, "local/P1First").await;
        let gate = rig.host.gate("switch.requested");
        let task = spawn_prepare(&rig, "p1-first");
        tokio::time::timeout(Duration::from_secs(25), gate.reached()).await.expect("Prepare waits at the host operation lock (switch.requested)");
        assert!(plinth_engines::job::process_alive(rig.beta_pid), "beta is still alive while the start waits for the host lock");
        let before_modified = std::fs::metadata(&rig.canonical).unwrap().modified().unwrap();
        let before_sha = plinth_core::hash::sha256_file(&rig.canonical).unwrap().0;
        let changed = plan_split_part(0, 2, 9);
        assert_eq!(changed.len(), std::fs::metadata(&rig.canonical).unwrap().len() as usize);
        std::fs::write(&rig.canonical, &changed).unwrap();
        std::fs::File::options().write(true).open(&rig.canonical).unwrap().set_modified(before_modified).unwrap();
        let after_sha = plinth_core::hash::sha256_file(&rig.canonical).unwrap().0;
        assert_ne!(after_sha, before_sha, "same-size same-mtime replacement still has different content");
        assert_eq!(plinth_runtime::digests::stat(&rig.canonical).map(|(n, _)| n), Some(changed.len() as u64));
        gate.open();
        let _ = tokio::time::timeout(Duration::from_secs(35), task).await.expect("Prepare run finishes after the gate opens");
        let after = v1_chat(rig.gw_port, "beta").await;
        let summary = format!("running={:?} backend={:?} http={} body={}", rig.host.running().map(|r| r.alias), rig.host.gateway.backend().map(|b| b.port), after.0, after.1);
        assert_local_p1_beta_still_serves(&rig, &summary);
        assert_eq!(after.0, 200, "loopback HTTP still serves beta: {summary}");
        assert!(after.1.contains("answer from beta"), "loopback answer came from beta: {summary}");
        let _ = &rig.renamed;
        cleanup_local_p1(&rig).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn codex_p1_later_shard_change_after_host_lock_before_stop_keeps_beta_serving() {
        let t = tempfile::tempdir().unwrap();
        let rig = local_p1_rig(&t, "local/P1Later").await;
        let gate = rig.host.gate("switch.locked");
        let task = spawn_prepare(&rig, "p1-later");
        tokio::time::timeout(Duration::from_secs(25), gate.reached()).await.expect("Prepare holds the host operation lock at switch.locked");
        assert!(plinth_engines::job::process_alive(rig.beta_pid), "beta is still alive after the host lock is taken");
        let before_modified = std::fs::metadata(&rig.second).unwrap().modified().unwrap();
        let before_sha = plinth_core::hash::sha256_file(&rig.second).unwrap().0;
        let changed = plan_split_part(1, 2, 7);
        assert_eq!(changed.len(), std::fs::metadata(&rig.second).unwrap().len() as usize);
        std::fs::write(&rig.second, &changed).unwrap();
        std::fs::File::options().write(true).open(&rig.second).unwrap().set_modified(before_modified).unwrap();
        assert_ne!(plinth_core::hash::sha256_file(&rig.second).unwrap().0, before_sha);
        gate.open();
        let _ = tokio::time::timeout(Duration::from_secs(35), task).await.expect("Prepare run finishes after the gate opens");
        let after = v1_chat(rig.gw_port, "beta").await;
        let summary = format!("running={:?} backend={:?} http={} body={}", rig.host.running().map(|r| r.alias), rig.host.gateway.backend().map(|b| b.port), after.0, after.1);
        assert_local_p1_beta_still_serves(&rig, &summary);
        assert_eq!(after.0, 200, "loopback HTTP still serves beta: {summary}");
        assert!(after.1.contains("answer from beta"), "loopback answer came from beta: {summary}");
        cleanup_local_p1(&rig).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn codex_p1_library_switch_while_waiting_after_host_lock_keeps_beta_serving() {
        let t = tempfile::tempdir().unwrap();
        let rig = local_p1_rig(&t, "local/P1Library").await;
        let gate = rig.host.gate("switch.locked");
        let task = spawn_prepare(&rig, "p1-library");
        tokio::time::timeout(Duration::from_secs(25), gate.reached()).await.expect("Prepare holds the host operation lock at switch.locked");
        let root_b = t.path().join("lib-b");
        std::fs::create_dir_all(&root_b).unwrap();
        let switched = tokio::time::timeout(Duration::from_secs(10), crate::real::settings::set(&rig.app, json!({"library_root": root_b.to_string_lossy()}))).await;
        assert!(switched.as_ref().is_ok_and(|r| r.is_ok()), "a library switch while the start waits after the host lock must not deadlock: {switched:?}");
        gate.open();
        let _ = tokio::time::timeout(Duration::from_secs(35), task).await.expect("Prepare run finishes after the gate opens");
        let after = v1_chat(rig.gw_port, "beta").await;
        let summary = format!("running={:?} backend={:?} http={} body={}", rig.host.running().map(|r| r.alias), rig.host.gateway.backend().map(|b| b.port), after.0, after.1);
        assert_local_p1_beta_still_serves(&rig, &summary);
        assert_eq!(after.0, 200, "loopback HTTP still serves beta: {summary}");
        assert!(after.1.contains("answer from beta"), "loopback answer came from beta: {summary}");
        cleanup_local_p1(&rig).await;
    }

    /// Devin severe (full-model hashing during switch downtime): full SHA-256 of every approved
    /// shard happens under the host operation lock BEFORE the healthy resident is stopped. After
    /// the stop (switch.stopped gate) the launch only rechecks cheap identity/stat pairs; replacing
    /// a later shard there refuses without another full hash read.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn devin_severe_full_hash_completes_before_stop_and_no_full_hash_after_stop() {
        let t = tempfile::tempdir().unwrap();
        let rig = local_p1_rig(&t, "local/DevinHash").await;
        plinth_core::hash::test_hooks::reset_file_hashes(&rig.canonical);
        plinth_core::hash::test_hooks::reset_file_hashes(&rig.second);
        let stop_gate = rig.host.gate("switch.stopped");
        let task = spawn_prepare(&rig, "devin-hash");
        tokio::time::timeout(Duration::from_secs(25), stop_gate.reached()).await.expect("Prepare verifies shards and stops the old resident, then reaches switch.stopped");
        let canonical_at_stop = plinth_core::hash::test_hooks::file_hashes(&rig.canonical);
        let second_at_stop = plinth_core::hash::test_hooks::file_hashes(&rig.second);
        assert!(canonical_at_stop >= 1, "the approved first shard was fully hashed before the old resident stopped");
        assert!(second_at_stop >= 1, "the approved later shard was fully hashed before the old resident stopped");
        assert!(rig.host.running().is_none() && rig.host.adopted_run().is_none(), "the host cleared the healthy beta publication at switch.stopped");
        // Replace the later shard with equal-length bytes while the old resident is already stopped:
        // the post-stop cheap watch must refuse it, and no full SHA-256 may run after the stop.
        let changed = plan_split_part(1, 2, 11);
        assert_eq!(changed.len(), std::fs::metadata(&rig.second).unwrap().len() as usize);
        std::fs::write(&rig.second, &changed).unwrap();
        stop_gate.open();
        let _ = tokio::time::timeout(Duration::from_secs(35), task).await.expect("Prepare run finishes after the stop gate opens");
        assert_eq!(plinth_core::hash::test_hooks::file_hashes(&rig.canonical), canonical_at_stop, "no full hash of the approved first shard after the stop");
        assert_eq!(plinth_core::hash::test_hooks::file_hashes(&rig.second), second_at_stop, "no full hash of the approved later shard after the stop");
        assert!(rig.host.running().is_none(), "the changed post-stop shard was not launched or published");
        assert!(rig.host.gateway.backend().is_none(), "the gateway has no backend for the refused changed shard");
        cleanup_local_p1(&rig).await;
        let _ = &rig.id;
        let _ = &rig.renamed;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn same_library_switch_commits_complete_successor_page_row_and_vision_identity() {
        let t = tempfile::tempdir().unwrap();
        let rig = local_p1_rig(&t, "local/SuccessorPage").await;
        *rig.app.ui.lock().unwrap() = json!({"notifications": false});
        rig.host.set_hardware_refresh_override(Some(HardwareFacts::default()));
        let projector = rig.renamed.parent().unwrap().join("mmproj-F16.gguf");
        std::fs::write(&projector, arch_gguf_bytes("clip", "mmproj")).unwrap();
        let old_page = rig.app.instance.lock().unwrap().clone();
        let old_token = old_page.instance_id.clone();
        assert!(old_token.starts_with("adopted:"), "beta page carries its adopted publication token: {old_token}");
        assert_eq!((old_page.repo.as_str(), old_page.file.as_str()), ("local/beta", "beta.gguf"));
        let old_vision = crate::real::chat::vision_state(rig.app.clone(), &old_page).await.expect("old plain beta has a vision state");
        assert!(!old_vision.projector_present, "old beta has no projector");

        // Let the host's real publication pump/watcher race the UI completion.
        crate::real::monitor::spawn_pump(rig.app.clone(), rig.handle.clone(), rig.host.metrics.subscribe(), rig.host.running_watch());
        let started_gate = rig.host.gate("switch.started");
        let task = spawn_prepare(&rig, "successor-page");
        tokio::time::timeout(Duration::from_secs(25), started_gate.reached()).await.expect("host publishes the successor and waits at switch.started");
        let running = rig.host.running().expect("successor is published on the host");

        // Let the host's real monitor pump observe the stop/publish transition, and simulate the old
        // adopted page exit callback landing in the same window before the UI completion records
        // the successor row.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let page = rig.app.instance.lock().unwrap().clone();
            if page.instance_id == running.instance || std::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let monitor_page = rig.app.instance.lock().unwrap().clone();
        assert_eq!(monitor_page.instance_id, running.instance, "the monitor pump observed the published successor");
        eprintln!("successor mid-switch page before old exit: state={} inst={} owner={:?}", monitor_page.state, monitor_page.instance_id, monitor_page.owner);
        crate::real::engine::adopted_page_exit(&rig.app, &rig.handle, &old_token, &plinth_engines::host::Ended::Stopped);
        started_gate.open();
        tokio::time::timeout(Duration::from_secs(35), task).await.expect("Prepare completes after switch.started").expect("join");

        let page = rig.app.instance.lock().unwrap().clone();
        let expected_repo = "local/SuccessorPage";
        let expected_file = "m-00001-of-00002-2.gguf";
        let summary = format!("page=(state={} repo={} file={} engine={} rev={:?} lib={:?} name={} alias={} pid={} port={} inst={} owner={:?}) running=(alias={} inst={} path={:?})",
            page.state, page.repo, page.file, page.engine, page.revision, page.library_id, page.name, page.alias, page.pid, page.port, page.instance_id, page.owner,
            running.alias, running.instance, running.model_path);
        assert_eq!(page.state, "running", "{summary}");
        assert_eq!(page.repo, expected_repo, "{summary}");
        assert_eq!(page.file, expected_file, "{summary}");
        assert_eq!(page.revision, None, "{summary}");
        assert_eq!(page.engine, "llama_cpp", "{summary}");
        assert_eq!(page.name, "SuccessorPage", "{summary}");
        assert_eq!(page.library_id.as_deref(), Some(rig.id.as_str()), "{summary}");
        assert_eq!(page.alias, running.alias, "{summary}");
        assert_eq!(page.instance_id, running.instance, "{summary}");
        assert_ne!(page.instance_id, old_token, "{summary}");
        assert!(matches!(page.owner, crate::real::state::Owner::Ui), "the successful UI switch owns the page: {summary}");
        assert!(page.pid != 0, "{summary}");
        assert_eq!(page.port, rig.app.settings.lock().unwrap().gateway_port, "{summary}");
        assert_eq!(page.mmproj, Some(plinth_engines::MmprojChoice::File(projector.clone())), "the page records the resolved automatic projector: {summary}");

        let vision = crate::real::chat::vision_state(rig.app.clone(), &page).await.expect("successor vision state");
        assert!(vision.projector_present && vision.understands_images, "the successor row sees its projector: {vision:?} {summary}");
        assert_eq!(vision.projector.as_ref().and_then(|p| p.parent()), Some(projector.parent().unwrap()), "projector belongs to the successor row: {vision:?} {summary}");

        // A late exit callback of the old adopted runner must not clear or rewrite the successor page.
        crate::real::engine::adopted_page_exit(&rig.app, &rig.handle, &old_token, &plinth_engines::host::Ended::Stopped);
        crate::real::engine::adopted_page_exit(&rig.app, &rig.handle, &old_token, &plinth_engines::host::Ended::Crashed { exit_code: Some(3), detail: None, run_dir: None });
        let after_exit = rig.app.instance.lock().unwrap().clone();
        assert_eq!(after_exit.state, "running", "late old exit leaves the successor running");
        assert_eq!(after_exit.repo, expected_repo, "late old exit leaves the successor row");
        assert_eq!(after_exit.file, expected_file, "late old exit leaves the successor file");
        assert_eq!(after_exit.library_id.as_deref(), Some(rig.id.as_str()), "late old exit leaves the successor library id");
        assert_eq!(after_exit.instance_id, running.instance, "late old exit leaves the successor instance id");
        assert_eq!(rig.app.launch_spec.lock().unwrap().as_deref().is_some(), true, "launch spec stays recorded");
        assert!(rig.app.run_dir.lock().unwrap().is_some(), "run dir stays recorded");
        cleanup_local_p1(&rig).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn same_library_switch_refusal_keeps_the_old_page_identity_and_vision() {
        let t = tempfile::tempdir().unwrap();
        let rig = local_p1_rig(&t, "local/RefusedPage").await;
        *rig.app.ui.lock().unwrap() = json!({"notifications": false});
        rig.host.set_hardware_refresh_override(Some(HardwareFacts::default()));
        let old_page = rig.app.instance.lock().unwrap().clone();
        let old_vision_path = find_model_path(&rig.lib.root(), &old_page.repo, &old_page.file);
        let gate = rig.host.gate("switch.requested");
        let task = spawn_prepare(&rig, "refused-page");
        tokio::time::timeout(Duration::from_secs(25), gate.reached()).await.expect("Prepare waits at switch.requested");
        let before_modified = std::fs::metadata(&rig.canonical).unwrap().modified().unwrap();
        let changed = plan_split_part(0, 2, 9);
        assert_eq!(changed.len(), std::fs::metadata(&rig.canonical).unwrap().len() as usize);
        std::fs::write(&rig.canonical, &changed).unwrap();
        std::fs::File::options().write(true).open(&rig.canonical).unwrap().set_modified(before_modified).unwrap();
        gate.open();
        tokio::time::timeout(Duration::from_secs(35), task).await.expect("Prepare finishes after the gate").expect("join");
        let page = rig.app.instance.lock().unwrap().clone();
        let after = v1_chat(rig.gw_port, "beta").await;
        let summary = format!("old=(state={} repo={} file={} engine={} rev={:?} lib={:?} name={} alias={} pid={} port={} inst={} mmproj={:?}) page=(state={} repo={} file={} engine={} rev={:?} lib={:?} name={} alias={} pid={} port={} inst={} mmproj={:?})",
            old_page.state, old_page.repo, old_page.file, old_page.engine, old_page.revision, old_page.library_id, old_page.name, old_page.alias, old_page.pid, old_page.port, old_page.instance_id, old_page.mmproj,
            page.state, page.repo, page.file, page.engine, page.revision, page.library_id, page.name, page.alias, page.pid, page.port, page.instance_id, page.mmproj);
        assert_eq!(page.state, old_page.state, "{summary}");
        assert_eq!(page.repo, old_page.repo, "{summary}");
        assert_eq!(page.file, old_page.file, "{summary}");
        assert_eq!(page.engine, old_page.engine, "{summary}");
        assert_eq!(page.revision, old_page.revision, "{summary}");
        assert_eq!(page.library_id, old_page.library_id, "{summary}");
        assert_eq!(page.name, old_page.name, "{summary}");
        assert_eq!(page.alias, old_page.alias, "{summary}");
        assert_eq!(page.pid, old_page.pid, "{summary}");
        assert_eq!(page.port, old_page.port, "{summary}");
        assert_eq!(page.instance_id, old_page.instance_id, "{summary}");
        assert_eq!(page.mmproj, old_page.mmproj, "{summary}");
        assert!(matches!(page.owner, crate::real::state::Owner::Ui), "{summary}");
        assert_eq!(find_model_path(&rig.lib.root(), &page.repo, &page.file), old_vision_path, "old page vision path preserved: {summary}");
        assert_local_p1_beta_still_serves(&rig, &summary);
        assert_eq!(after.0, 200, "loopback HTTP still serves beta: {summary}");
        assert!(after.1.contains("answer from beta"), "loopback answer came from beta: {summary}");
        cleanup_local_p1(&rig).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn post_stop_unsampled_edit_with_restored_mtime_is_refused_without_post_stop_full_hash() {
        let t = tempfile::tempdir().unwrap();
        let rig = large_local_p1_rig(&t, "local/UnsampledEdit", 1 << 20).await;
        *rig.app.ui.lock().unwrap() = json!({"notifications": false});
        rig.host.set_hardware_refresh_override(Some(HardwareFacts::default()));
        plinth_core::hash::test_hooks::reset_file_hashes(&rig.canonical);
        plinth_core::hash::test_hooks::reset_file_hashes(&rig.second);
        let stop_gate = rig.host.gate("switch.stopped");
        let task = spawn_prepare(&rig, "unsampled-post-stop");
        tokio::time::timeout(Duration::from_secs(25), stop_gate.reached()).await.expect("Prepare reaches switch.stopped after full pre-stop hashing");
        let canonical_at_stop = plinth_core::hash::test_hooks::file_hashes(&rig.canonical);
        let second_at_stop = plinth_core::hash::test_hooks::file_hashes(&rig.second);
        assert!(canonical_at_stop >= 1 && second_at_stop >= 1, "both approved shards were fully hashed under the lock before stop: {canonical_at_stop}/{second_at_stop}");
        assert!(rig.host.running().is_none() && rig.host.adopted_run().is_none(), "old resident stopped at switch.stopped");

        let before_modified = std::fs::metadata(&rig.second).unwrap().modified().unwrap();
        let before_stat = plinth_runtime::digests::stat(&rig.second).unwrap();
        let before_identity = plinth_runtime::filelock::identity_of(&rig.second).unwrap().token();
        let before_witness = plinth_runtime::digests::witness(&rig.second).unwrap();
        let before_sha = plinth_core::hash::sha256_file(&rig.second).unwrap().0;
        let off: u64 = 128 * 1024;
        let len = std::fs::metadata(&rig.second).unwrap().len();
        assert!(off + 1 < len / 2 - 64 * 1024, "the chosen byte lies outside the sampled first/middle/last windows");
        {
            use std::io::{Read, Seek, SeekFrom, Write};
            let mut f = std::fs::File::options().read(true).write(true).open(&rig.second).unwrap();
            let mut one = [0u8; 1];
            f.seek(SeekFrom::Start(off)).unwrap();
            f.read_exact(&mut one).unwrap();
            f.seek(SeekFrom::Start(off)).unwrap();
            f.write_all(&[one[0] ^ 0x01]).unwrap();
            f.flush().unwrap();
            f.set_modified(before_modified).unwrap();
        }
        let after_stat = plinth_runtime::digests::stat(&rig.second).unwrap();
        let after_identity = plinth_runtime::filelock::identity_of(&rig.second).unwrap().token();
        let after_witness = plinth_runtime::digests::witness(&rig.second).unwrap();
        let after_sha = plinth_core::hash::sha256_file(&rig.second).unwrap().0;
        assert_eq!(before_identity, after_identity, "in-place one-byte edit keeps the file identity");
        assert_eq!(before_stat, after_stat, "in-place edit with restored mtime keeps size and stat pair");
        assert_eq!(before_witness, after_witness, "the unsampled byte leaves the sample witness unchanged");
        assert_ne!(before_sha, after_sha, "the full digest changed");
        let canonical_before_gate = plinth_core::hash::test_hooks::file_hashes(&rig.canonical);
        let second_before_gate = plinth_core::hash::test_hooks::file_hashes(&rig.second);
        stop_gate.open();
        tokio::time::timeout(Duration::from_secs(45), task).await.expect("Prepare finishes after switch.stopped").expect("join");
        let running = rig.host.running().map(|r| r.alias);
        let backend = rig.host.gateway.backend().map(|b| b.port);
        let canonical_after = plinth_core::hash::test_hooks::file_hashes(&rig.canonical);
        let second_after = plinth_core::hash::test_hooks::file_hashes(&rig.second);
        let summary = format!("running={running:?} backend={backend:?} hashes_at_stop={canonical_at_stop}/{second_at_stop} hashes_before_gate={canonical_before_gate}/{second_before_gate} hashes_after={canonical_after}/{second_after} offset={off} before_sha={before_sha} after_sha={after_sha}");
        cleanup_local_p1(&rig).await;
        assert_eq!(canonical_after, canonical_before_gate, "no full hash of the first shard after stop: {summary}");
        assert_eq!(second_after, second_before_gate, "no full hash of the later shard after stop: {summary}");
        assert!(running.is_none(), "the unsampled post-stop edit must be refused, not launched: {summary}");
        assert!(backend.is_none(), "the refused successor is not routed: {summary}");
    }


    /// Devin non-severe (head 3b2924c): a successful switch to a pinned revision with its own
    /// automatic projector must publish the successor's exact row identity and the resolved
    /// projector on the page, and the chat attachment capability must read that pinned row's
    /// projector instead of resolving the unpinned `main` row.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pinned_revision_auto_projector_after_switch_keeps_successor_identity_and_images() {
        let t = tempfile::tempdir().unwrap();
        let rig = local_p1_rig(&t, "local/PinnedBase").await;
        *rig.app.ui.lock().unwrap() = json!({"notifications": false});
        rig.host.set_hardware_refresh_override(Some(HardwareFacts::default()));
        let commit = "a".repeat(40);
        let repo_dir = rig.lib.root().join("models").join("acme").join("Pinned");
        let rev_dir = repo_dir.join(&commit);
        let main_dir = repo_dir.join("main");
        std::fs::create_dir_all(&rev_dir).unwrap();
        std::fs::create_dir_all(&main_dir).unwrap();
        let model = rev_dir.join("model.gguf");
        let main_model = main_dir.join("model.gguf");
        let projector = rev_dir.join("mmproj-F16.gguf");
        std::fs::write(&model, arch_gguf_bytes("llama", "Pinned vision")).unwrap();
        std::fs::write(&projector, arch_gguf_bytes("clip", "mmproj")).unwrap();
        std::fs::write(&main_model, arch_gguf_bytes("llama", "Main text")).unwrap();
        let id = format!("acme/Pinned/{commit}/model.gguf");
        let res = crate::real::engine::start_instance_approved_checked(
            &rig.app, &rig.handle, "acme/Pinned", "model.gguf", "llama_cpp",
            json!({"preset": "balanced", "devices": "cpu"}), None, None,
            Some(&commit), Some(&id), None,
        ).await;
        res.unwrap_or_else(|e| panic!("pinned revision switch: {}", e.english()));
        let page = rig.app.instance.lock().unwrap().clone();
        let running = rig.host.running().expect("successor published on the host");
        let summary = format!("page=(state={} repo={} file={} engine={} rev={:?} lib={:?} alias={} inst={} mmproj={:?}) running=(alias={} inst={} path={:?})",
            page.state, page.repo, page.file, page.engine, page.revision, page.library_id, page.alias, page.instance_id, page.mmproj,
            running.alias, running.instance, running.model_path);
        assert_eq!(page.state, "running", "{summary}");
        assert_eq!(page.repo, "acme/Pinned", "{summary}");
        assert_eq!(page.file, "model.gguf", "{summary}");
        assert_eq!(page.revision.as_deref(), Some(commit.as_str()), "{summary}");
        assert_eq!(page.library_id.as_deref(), Some(id.as_str()), "{summary}");
        assert_eq!(page.engine, "llama_cpp", "{summary}");
        assert_eq!(page.instance_id, running.instance, "{summary}");
        assert_eq!(page.alias, running.alias, "{summary}");
        assert_eq!(running.model_path, model, "the successor loaded the pinned revision file, not main: {summary}");
        assert_eq!(page.mmproj, Some(plinth_engines::MmprojChoice::File(projector.clone())), "the page records the resolved automatic projector: {summary}");
        let vision = crate::real::chat::vision_state(rig.app.clone(), &page).await.expect("pinned vision state");
        assert_eq!(vision.projector.as_deref(), Some(projector.as_path()), "vision resolves the pinned row's projector: {vision:?} {summary}");
        assert!(vision.projector_present && vision.understands_images, "the pinned row sees its projector: {vision:?} {summary}");
        assert!(plinth_engines::attachments::accepts_images(&vision), "image attachments stay enabled: {vision:?} {summary}");
        cleanup_local_p1(&rig).await;
    }

    /// Codex r4976538821: a stopped adopted-exit callback that already passed its token check must
    /// not clear a successor's run_dir/launch_spec after the successor is published. The callback's
    /// token check/cleanup and the successor page+metadata commit are serialized.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stale_adopted_stop_callback_cannot_clear_successor_metadata() {
        let t = tempfile::tempdir().unwrap();
        let rig = local_p1_rig(&t, "local/ExitStopRace").await;
        *rig.app.ui.lock().unwrap() = json!({"notifications": false});
        rig.host.set_hardware_refresh_override(Some(HardwareFacts::default()));
        let old_token = rig.app.instance.lock().unwrap().instance_id.clone();
        assert!(old_token.starts_with("adopted:"), "beta page is adopted: {old_token}");
        let gate = rig.app.sync_test_gate("adopted.page_exit.checked");
        let wait_gate = gate.clone();
        let waited = tokio::task::spawn_blocking(move || wait_gate.wait_reached());
        let (app, handle, token) = (rig.app.clone(), rig.handle.clone(), old_token.clone());
        let callback = std::thread::spawn(move || {
            crate::real::engine::adopted_page_exit(&app, &handle, &token, &plinth_engines::host::Ended::Stopped);
        });
        tokio::time::timeout(Duration::from_secs(10), waited).await.expect("callback paused after token check").unwrap();
        let started_gate = rig.host.gate("switch.started");
        let task = spawn_prepare(&rig, "exit-stop-race");
        tokio::time::timeout(Duration::from_secs(25), started_gate.reached()).await.expect("successor published on the host");
        started_gate.open();
        // With serialized publication the successor's UI commit waits for the old callback; let
        // the old code, which has no such serialization, finish its page+metadata publication here.
        tokio::time::sleep(Duration::from_millis(800)).await;
        gate.open();
        tokio::time::timeout(Duration::from_secs(35), task).await.expect("Prepare finishes after the gate").expect("join");
        callback.join().unwrap();
        let page = rig.app.instance.lock().unwrap().clone();
        let running = rig.host.running().expect("successor still running");
        let launch_spec = rig.app.launch_spec.lock().unwrap().clone();
        let run_dir = rig.app.run_dir.lock().unwrap().clone();
        let summary = format!("page=(state={} repo={} file={} inst={}) running={} launch_spec={} run_dir={:?}",
            page.state, page.repo, page.file, page.instance_id, running.instance, launch_spec.is_some(), run_dir);
        assert_eq!(page.state, "running", "{summary}");
        assert_eq!(page.instance_id, running.instance, "{summary}");
        assert_eq!(page.repo, "local/ExitStopRace", "{summary}");
        assert!(launch_spec.is_some(), "successor launch spec stays recorded: {summary}");
        assert!(run_dir.is_some(), "successor run dir stays recorded: {summary}");
        cleanup_local_p1(&rig).await;
    }

    /// Codex r4976538821: a stale crashed adopted-exit callback must not write its old crash error
    /// (or send its old model_stopped notification) after a successor is ready and published. The
    /// callback's check, page update, log and notification are serialized with successor publication.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stale_adopted_crash_callback_cannot_log_error_after_successor_ready() {
        let t = tempfile::tempdir().unwrap();
        let rig = local_p1_rig(&t, "local/ExitCrashRace").await;
        *rig.app.ui.lock().unwrap() = json!({"notifications": false});
        rig.host.set_hardware_refresh_override(Some(HardwareFacts::default()));
        let old_token = rig.app.instance.lock().unwrap().instance_id.clone();
        let gate = rig.app.sync_test_gate("adopted.page_exit.checked");
        let wait_gate = gate.clone();
        let waited = tokio::task::spawn_blocking(move || wait_gate.wait_reached());
        let (app, handle, token) = (rig.app.clone(), rig.handle.clone(), old_token.clone());
        let callback = std::thread::spawn(move || {
            crate::real::engine::adopted_page_exit(&app, &handle, &token, &plinth_engines::host::Ended::Crashed {
                exit_code: Some(37),
                detail: Some("OLD_ADOPTED_CRASH_DIAGNOSTIC".into()),
                run_dir: Some(std::path::PathBuf::from("old-run-dir")),
            });
        });
        tokio::time::timeout(Duration::from_secs(10), waited).await.expect("crash callback paused after token check").unwrap();
        let started_gate = rig.host.gate("switch.started");
        let task = spawn_prepare(&rig, "exit-crash-race");
        tokio::time::timeout(Duration::from_secs(25), started_gate.reached()).await.expect("successor published on the host");
        started_gate.open();
        tokio::time::sleep(Duration::from_millis(800)).await;
        gate.open();
        tokio::time::timeout(Duration::from_secs(35), task).await.expect("Prepare finishes after the gate").expect("join");
        callback.join().unwrap();
        let page = rig.app.instance.lock().unwrap().clone();
        let running = rig.host.running().expect("successor still running");
        let logs: Vec<String> = rig.app.logs.lock().unwrap().iter().map(|l| format!("{} {}: {}", l.level, l.source, l.text)).collect();
        let crash_idx = logs.iter().position(|l| l.contains("OLD_ADOPTED_CRASH_DIAGNOSTIC") && l.starts_with("error"));
        let ready_idx = logs.iter().position(|l| l.contains("is ready"));
        let summary = format!("page=(state={} repo={} inst={}) running={} crash_idx={crash_idx:?} ready_idx={ready_idx:?} launch_spec={} run_dir={}",
            page.state, page.repo, page.instance_id, running.instance, rig.app.launch_spec.lock().unwrap().is_some(), rig.app.run_dir.lock().unwrap().is_some());
        assert_eq!(page.state, "running", "successor page stays running: {summary}");
        assert_eq!(page.instance_id, running.instance, "{summary}");
        assert_eq!(page.repo, "local/ExitCrashRace", "{summary}");
        assert!(rig.app.launch_spec.lock().unwrap().is_some() && rig.app.run_dir.lock().unwrap().is_some(), "successor metadata stays recorded: {summary}");
        assert!(crash_idx.is_none() || ready_idx.is_some_and(|r| crash_idx.unwrap() < r),
            "the stale crash error must not be logged after the successor is ready: {summary} logs={logs:?}");
        cleanup_local_p1(&rig).await;
    }


    struct CompanionVisionRig {
        rig: LocalP1Rig,
        repo: String,
        main: PathBuf,
        projector: PathBuf,
        companion: PathBuf,
        main_id: String,
        companion_id: String,
    }

    async fn companion_vision_rig(t: &tempfile::TempDir, folder: &str) -> CompanionVisionRig {
        let repo = format!("local/{folder}");
        let rig = local_p1_rig(t, &repo).await;
        *rig.app.ui.lock().unwrap() = json!({"notifications": false});
        rig.host.set_hardware_refresh_override(Some(HardwareFacts::default()));
        let dir = rig.lib.root().join("models").join("local").join(folder).join("imported");
        let main = dir.join("Model.gguf");
        let projector = dir.join("mmproj-F16.gguf");
        let companion = dir.join("Model-MTP-Q8_0.gguf");
        std::fs::write(&main, arch_gguf_bytes("llama", "Companion vision main")).unwrap();
        std::fs::write(&projector, arch_gguf_bytes("clip", "mmproj")).unwrap();
        std::fs::write(&companion, arch_gguf_bytes("llama", "draft companion layer")).unwrap();
        assert!(companion.is_file());
        let main_id = format!("{repo}/imported/Model.gguf");
        let companion_id = format!("{repo}/imported/Model-MTP-Q8_0.gguf");
        CompanionVisionRig { rig, repo, main, projector, companion, main_id, companion_id }
    }

    async fn start_companion_vision(case: &CompanionVisionRig) -> crate::real::state::Instance {
        let res = crate::real::engine::start_instance_approved_checked(
            &case.rig.app, &case.rig.handle, &case.repo, "Model-MTP-Q8_0.gguf", "llama_cpp",
            json!({"preset": "balanced", "devices": "cpu"}), None, None, None, Some(&case.companion_id), None,
        ).await;
        res.unwrap_or_else(|e| panic!("saved companion selection starts: {}", e.english()));
        let page = case.rig.app.instance.lock().unwrap().clone();
        let running = case.rig.host.running().expect("the companion selection runs the redirected main weights");
        assert_eq!(page.state, "running");
        assert_eq!(page.repo, case.repo);
        assert_eq!(page.file, "Model-MTP-Q8_0.gguf", "the page keeps the saved companion filename");
        assert_eq!(page.library_id.as_deref(), Some(case.main_id.as_str()), "the page records the redirected main weights id");
        assert_eq!(running.model_path, case.main, "the engine runs the redirected main weights");
        let path = crate::real::library::vision_model_path(
            &case.rig.lib.root(), &case.repo, page.revision.as_deref(), &page.file, page.library_id.as_deref(),
        ).expect("vision lookup follows the companion redirect inside the recorded row");
        assert_eq!(path, case.main);
        page
    }

    /// Devin non-severe (head 2eb6fc9): a saved unpinned companion selection redirects to the
    /// main weights and the page records that main row id; the chat must still read the main
    /// model's automatic projector instead of disabling images because the companion name and
    /// row id differ.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn saved_companion_selection_keeps_automatic_projector_and_chat_images() {
        let t = tempfile::tempdir().unwrap();
        let case = companion_vision_rig(&t, "CompanionAuto").await;
        let page = start_companion_vision(&case).await;
        assert_eq!(page.mmproj, Some(plinth_engines::MmprojChoice::File(case.projector.clone())), "the page records the resolved automatic projector");
        let vision = crate::real::chat::vision_state(case.rig.app.clone(), &page).await.expect("companion selection vision state");
        assert_eq!(vision.projector.as_deref(), Some(case.projector.as_path()));
        assert!(vision.projector_present && vision.understands_images);
        assert!(plinth_engines::attachments::accepts_images(&vision), "chat images stay enabled: {vision:?}");
        cleanup_local_p1(&case.rig).await;
    }

    /// An explicit projector saved for the redirected main model overrides the automatic one
    /// even when the page was started from a saved companion selection.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn saved_companion_selection_explicit_projector_overrides_auto_and_keeps_chat_images() {
        let t = tempfile::tempdir().unwrap();
        let case = companion_vision_rig(&t, "CompanionExplicit").await;
        let explicit = case.rig.lib.root().join("models").join("local").join("CompanionExplicit").join("imported").join("mmproj-explicit.gguf");
        std::fs::write(&explicit, arch_gguf_bytes("clip", "explicit mmproj")).unwrap();
        assert_ne!(explicit, case.projector);
        let eng_lib = plinth_engines::Library::new(&case.rig.lib.root());
        let store = plinth_engines::modelmeta::ModelStore::new(&eng_lib);
        store.set_mmproj(&case.main_id, plinth_engines::modelmeta::MmprojSetting::File {
            file: format!("{}/imported/mmproj-explicit.gguf", case.repo),
        }).unwrap();
        let page = start_companion_vision(&case).await;
        assert_eq!(page.mmproj, Some(plinth_engines::MmprojChoice::File(explicit.clone())), "the page records the explicit projector");
        let vision = crate::real::chat::vision_state(case.rig.app.clone(), &page).await.expect("explicit projector vision state");
        assert_eq!(vision.projector.as_deref(), Some(explicit.as_path()));
        assert!(vision.projector_present && vision.understands_images);
        assert!(plinth_engines::attachments::accepts_images(&vision), "chat images stay enabled: {vision:?}");
        cleanup_local_p1(&case.rig).await;
    }

    /// An explicit Off saved for the redirected main model is what the page records and what
    /// keeps chat images disabled, while the vision facts still come from the resolved model.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn saved_companion_selection_explicit_off_keeps_chat_images_off() {
        let t = tempfile::tempdir().unwrap();
        let case = companion_vision_rig(&t, "CompanionOff").await;
        let eng_lib = plinth_engines::Library::new(&case.rig.lib.root());
        let store = plinth_engines::modelmeta::ModelStore::new(&eng_lib);
        store.set_mmproj(&case.main_id, plinth_engines::modelmeta::MmprojSetting::Off).unwrap();
        let page = start_companion_vision(&case).await;
        assert_eq!(page.mmproj, Some(plinth_engines::MmprojChoice::Off), "the page records the explicit Off");
        let vision = crate::real::chat::vision_state(case.rig.app.clone(), &page).await.expect("vision state still resolves the model row with Off");
        assert!(vision.turned_off && !vision.projector_present && !vision.understands_images, "vision is off: {vision:?}");
        assert!(!plinth_engines::attachments::accepts_images(&vision), "chat images are disabled: {vision:?}");
        cleanup_local_p1(&case.rig).await;
    }

    struct RvUpdateFeed {
        base: String,
        state: Arc<std::sync::Mutex<(u32, String)>>,
        stop: Arc<std::sync::atomic::AtomicBool>,
        join: Option<std::thread::JoinHandle<()>>,
    }

    impl RvUpdateFeed {
        fn set(&self, build: u32, mode: &str) {
            *self.state.lock().unwrap() = (build, mode.to_string());
        }
    }

    impl Drop for RvUpdateFeed {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }

    fn rv_fake_llama_server() -> std::path::PathBuf {
        let me = std::env::current_exe().unwrap();
        for ancestor in me.ancestors().skip(1) {
            let candidate = ancestor.join("examples").join(format!("fake_llama_server{}", std::env::consts::EXE_SUFFIX));
            if candidate.is_file() {
                return candidate;
            }
        }
        panic!("fake_llama_server was not found above {}; build the plinth-engines example first", me.display());
    }

    fn rv_update_zip(build: u32, mode: &str) -> Vec<u8> {
        use std::io::{Cursor, Write};
        let mut out = Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(&mut out);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("llama-server.exe", options).unwrap();
        zip.write_all(&std::fs::read(rv_fake_llama_server()).unwrap()).unwrap();
        zip.start_file("fake.txt", options).unwrap();
        zip.write_all(format!("build={build}\nmode={mode}\n").as_bytes()).unwrap();
        zip.finish().unwrap();
        out.into_inner()
    }

    fn rv_update_feed() -> RvUpdateFeed {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop2 = stop.clone();
        let base2 = base.clone();
        let state = Arc::new(std::sync::Mutex::new((200, "ok".to_string())));
        let state2 = state.clone();
        let join = std::thread::spawn(move || {
            while !stop2.load(std::sync::atomic::Ordering::SeqCst) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                let _ = reader.read_line(&mut first);
                let mut rest = String::new();
                let _ = reader.read_to_string(&mut rest);
                let path = first.split_whitespace().nth(1).unwrap_or("/");
                let (build, mode) = state2.lock().unwrap().clone();
                let zip = rv_update_zip(build, &mode);
                let tag = format!("b{build}");
                if path.starts_with("/dl/") {
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", zip.len());
                    let _ = stream.write_all(&zip);
                    continue;
                }
                let digest = plinth_core::hash::sha256_bytes(&zip);
                let body = if path.ends_with("/releases/latest") {
                    json!({
                        "tag_name": "v9.9.9", "name": "v9.9.9", "html_url": "https://github.com/x/y/releases/tag/v9.9.9",
                        "published_at": "2026-12-04T08:21:49Z", "prerelease": false,
                        "body": format!("Big release.\n\n**Nightly build:** [{tag}](https://github.com/x/y/releases/tag/{tag})\n"),
                        "assets": []
                    })
                } else {
                    json!({
                        "tag_name": tag.clone(), "name": tag.clone(), "html_url": format!("https://github.com/x/y/releases/tag/{tag}"),
                        "published_at": "2026-12-05T00:00:00Z", "prerelease": true, "body": "",
                        "assets": [{"name": format!("llama-{tag}-bin-win-cpu-x64.zip"), "size": zip.len(), "digest": format!("sha256:{digest}"), "browser_download_url": format!("{base2}/dl/llama-{tag}-bin-win-cpu-x64.zip")}]
                    })
                };
                let body = serde_json::to_vec(&body).unwrap();
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(&body);
            }
        });
        RvUpdateFeed { base, state, stop, join: Some(join) }
    }

    struct RvGithubEnv(Option<std::ffi::OsString>);
    impl Drop for RvGithubEnv {
        fn drop(&mut self) {
            if let Some(old) = self.0.take() {
                std::env::set_var("PLINTH_TEST_GITHUB", old);
            } else {
                std::env::remove_var("PLINTH_TEST_GITHUB");
            }
            std::env::remove_var("PLINTH_NO_MIRROR");
        }
    }

    fn rv_github(feed: &RvUpdateFeed) -> RvGithubEnv {
        let old = std::env::var_os("PLINTH_TEST_GITHUB");
        std::env::set_var("PLINTH_TEST_GITHUB", &feed.base);
        std::env::set_var("PLINTH_NO_MIRROR", "1");
        RvGithubEnv(old)
    }

    fn rv_active_version(lib: &plinth_engines::Library) -> String {
        plinth_engines::active::read(lib, plinth_engines::EngineId::LlamaCpp).map(|p| p.active).unwrap_or_default()
    }

    /// r4986974424: the update smoke test passes, but the model start fails. The old pointer,
    /// instance and route must be restored; a failed restore must be reported, not hidden.
    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r4986974424_smoke_success_load_failure_restores_old_build_and_route() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, _id_b) = desktop_start_rig(&t).await;
        let feed = rv_update_feed();
        let _env = rv_github(&feed);
        let matched = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched, None).await.expect("alpha starts adopted");
        let model = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let bytes = std::fs::read(&model).unwrap();
        std::fs::remove_file(&model).unwrap();
        // The first new-build start sees the missing row and fails. Restore the bytes only after
        // the recovery code has put the old pointer back, so its real old-build start can succeed.
        let gate = app.test_gate("engupd.recovery.before_start");
        let update = tokio::spawn({
            let app = app.clone();
            async move {
                crate::real::engupd::rv_accept_run_update(
                    &app, &exact_llama_handle(&app), "r498697-load-fail", plinth_engines::EngineId::LlamaCpp,
                    Arc::new(std::sync::atomic::AtomicBool::new(false)), true,
                    plinth_engines::host::IfRunning::StopUpdateRestart, None,
                ).await
            }
        });
        gate.reached().await;
        assert_eq!(rv_active_version(&lib), "b100-cpu", "the old installed folder is restored before its process starts");
        std::fs::write(&model, &bytes).unwrap();
        gate.open();
        let value = update.await.unwrap().expect("the update report is returned");
        let page = app.instance.lock().unwrap().clone();
        let running = host.running();
        let backend = host.gateway.backend().map(|b| b.port);
        let runner = inst.registry.runner_handle("alpha").await.unwrap();
        eprintln!("R498697_LOAD_FAIL value={} active={} page_state={} running={running:?} backend={backend:?}", value, rv_active_version(&lib), page.state);
        assert_eq!(value["outcome"], "failed", "a recovered update is not reported as kept");
        assert_eq!(value["active_version"], "b100");
        assert_eq!(value["model"]["restart_error"], true, "the first new-build start failed");
        assert_eq!(value["model"]["rolled_back"], true);
        assert_eq!(value["model"]["old_build_restarted"], true);
        assert_eq!(running.as_ref().map(|r| r.build.version.as_str()), Some("b100"));
        assert_eq!(page.state, "running", "the old instance/page is really restored");
        assert_eq!(page.pid, runner.view().pid.unwrap());
        assert_eq!(page.instance_id, running.as_ref().unwrap().instance);
        assert_eq!(page.port, running.as_ref().unwrap().port);
        assert!(running.is_some() && backend.is_some(), "the old instance route is restored");
        assert_eq!(inst.store.get("alpha").unwrap().engine.version.as_deref(), Some("b100"), "the persisted pin never changed");
        let token = runner.token();
        let _ = inst.registry.stop_generation("alpha", token).await;
    }

    /// If the old build cannot be started either, the report keeps the failure visible and never
    /// invents a running route. The restored old pointer still allows a later ordinary start.
    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn adopted_update_reports_old_build_recovery_failure() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, _id_b) = desktop_start_rig(&t).await;
        let feed = rv_update_feed();
        let _env = rv_github(&feed);
        let matched = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched, None).await.expect("alpha starts adopted");
        let model = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let bytes = std::fs::read(&model).unwrap();
        std::fs::remove_file(&model).unwrap();
        let value = crate::real::engupd::rv_accept_run_update(
            &app, &exact_llama_handle(&app), "r498697-recovery-fail", plinth_engines::EngineId::LlamaCpp,
            Arc::new(std::sync::atomic::AtomicBool::new(false)), true,
            plinth_engines::host::IfRunning::StopUpdateRestart, None,
        ).await.expect("both start failures are returned as a report");
        assert_eq!(value["outcome"], "failed");
        assert_eq!(value["active_version"], "b100");
        assert_eq!(value["model"]["restart_error"], true);
        assert_eq!(value["model"]["rolled_back"], false);
        assert_eq!(value["model"]["rollback_failed"], true);
        assert_eq!(value["model"]["old_build_restarted"], false);
        assert_eq!(rv_active_version(&lib), "b100-cpu");
        assert!(host.running().is_none() && host.gateway.backend().is_none());
        let page = app.instance.lock().unwrap().clone();
        assert_eq!(page.state, "stopped");
        assert_eq!(page.pid, 0);
        assert_eq!(page.port, 0);
        assert!(page.instance_id.is_empty());
        std::fs::write(&model, &bytes).unwrap();
        start_adopted_inner(&app, None, &matched, None).await.expect("the original pin can be started later");
        assert_eq!(host.running().unwrap().build.version, "b100");
        let token = inst.registry.runner_handle("alpha").await.unwrap().token();
        let _ = inst.registry.stop_generation("alpha", token).await;
    }

    /// r4986974423: two named instances of one row still have an exact adopted alias to restart.
    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r4986974423_two_named_aliases_restart_the_actual_adopted_alias() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_start_rig(&t).await;
        let feed = rv_update_feed();
        let _env = rv_github(&feed);
        let matched = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched, None).await.expect("alpha starts adopted");
        let _both_named = match_instance_for(&lib.root(), "local/beta", "beta.gguf", None, Some(&id_b)).await.expect("beta is another named definition of the same library");
        let value = crate::real::engupd::rv_accept_run_update(
            &app, &exact_llama_handle(&app), "r498697-two-named", plinth_engines::EngineId::LlamaCpp,
            Arc::new(std::sync::atomic::AtomicBool::new(false)), true,
            plinth_engines::host::IfRunning::StopUpdateRestart, None,
        ).await.expect("the update report is returned");
        let running = host.running();
        let page = app.instance.lock().unwrap().clone();
        eprintln!("R498697_TWO_NAMED value={} running={running:?} page_state={} page_alias={} backend={:?}", value, page.state, page.alias, host.gateway.backend().map(|b| b.port));
        if host.adopted_run().is_some() {
            let token = inst.registry.runner_handle("alpha").await.unwrap().token();
            let _ = inst.registry.stop_generation("alpha", token).await;
        }
        assert_eq!(value["outcome"], "updated");
        assert_eq!(running.as_ref().map(|r| r.alias.as_str()), Some("alpha"), "the actual adopted alias, not an ambiguous/named guess, restarts");
        assert_eq!(page.state, "running");
        assert_eq!(page.alias, "alpha");
    }

    /// r4986974423: default plus one named match restarts the named alias and leaves default stopped.
    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r4986974423_default_and_named_restart_the_named_alias_only() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, _id_b) = desktop_start_rig(&t).await;
        let mut default_def = inst.store.get("alpha").unwrap();
        default_def.alias = "default".into();
        inst.store.put(&default_def).unwrap();
        inst.registry.refresh().await;
        let feed = rv_update_feed();
        let _env = rv_github(&feed);
        let matched = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched, None).await.expect("alpha starts adopted");
        let value = crate::real::engupd::rv_accept_run_update(
            &app, &exact_llama_handle(&app), "r498697-default-named", plinth_engines::EngineId::LlamaCpp,
            Arc::new(std::sync::atomic::AtomicBool::new(false)), true,
            plinth_engines::host::IfRunning::StopUpdateRestart, None,
        ).await.expect("the update report is returned");
        let running = host.running();
        let page = app.instance.lock().unwrap().clone();
        let default_state = inst.registry.get("default").await.unwrap().view.state;
        eprintln!("R498697_DEFAULT_NAMED value={} running={running:?} page_state={} page_alias={} default_state={default_state:?}", value, page.state, page.alias);
        if host.adopted_run().is_some() {
            let token = inst.registry.runner_handle("alpha").await.unwrap().token();
            let _ = inst.registry.stop_generation("alpha", token).await;
        }
        assert_eq!(running.as_ref().map(|r| r.alias.as_str()), Some("alpha"));
        assert_eq!(page.alias, "alpha");
        assert_eq!(default_state, plinth_engines::runner::RunnerState::Stopped);
    }

    /// r4986974419: a supervisor successor published after the host operation must not be stopped
    /// by the desktop's adopted restart or by a later refusal.
    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r4986974419_supervisor_successor_is_not_stopped_by_adopted_restart() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, _id_b) = desktop_start_rig(&t).await;
        host.set_hardware_refresh_override(Some(HardwareFacts::default()));
        let feed = rv_update_feed();
        let _env = rv_github(&feed);
        let matched = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched, None).await.expect("alpha starts adopted");
        let switch_gate = app.switch_gate.lock().await;
        let update = tokio::spawn({
            let (app, lib) = (app.clone(), lib.clone());
            async move {
                crate::real::engupd::rv_accept_run_update(
                    &app, &exact_llama_handle(&app), "r498697-supervisor-race", plinth_engines::EngineId::LlamaCpp,
                    Arc::new(std::sync::atomic::AtomicBool::new(false)), true,
                    plinth_engines::host::IfRunning::StopUpdateRestart, None,
                ).await
            }
        });
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let supervisor_model_path = lib.root().join("models/local/supervisor/main/supervisor.gguf");
        std::fs::create_dir_all(supervisor_model_path.parent().unwrap()).unwrap();
        std::fs::write(&supervisor_model_path, arch_gguf_bytes("llama", "supervisor successor")).unwrap();
        let model = plinth_engines::ModelFiles::from_gguf(&supervisor_model_path).unwrap();
        let adapter = crate::real::engine::adapter(&app, lib.root());
        host.switch_to(
            Arc::new(adapter), &model, &plinth_engines::LaunchOptions::default(), plinth_engines::types::PresetId::Balanced,
            &HardwareFacts::default(), &plinth_engines::supervisor::StartOptions { ready_timeout: Duration::from_secs(20), poll_interval: Duration::from_millis(25) },
            &plinth_engines::adapter::NoProgress,
        ).await.expect("supervisor successor publishes after the update operation");
        let successor = host.running().unwrap();
        let successor_pid = successor.instance.clone();
        let successor_port = successor.port;
        drop(switch_gate);
        let value = tokio::time::timeout(Duration::from_secs(30), update).await.expect("update joins").expect("join").expect("update report");
        let supervisor_alive = host.running().is_some_and(|r| r.instance == successor_pid);
        let backend = host.gateway.backend().map(|b| b.port);
        let page = app.instance.lock().unwrap().clone();
        let supervisor_status = host.supervisor.status().await.expect("the supervisor successor is live");
        eprintln!("R498697_SUPERVISOR value={} successor={successor_pid} successor_port={successor_port} supervisor_alive={supervisor_alive} backend={backend:?} page=({}/{}/{}/{}) running={:?}", value, page.state, page.pid, page.port, page.instance_id, host.running());
        assert_eq!(page.state, "running");
        assert_eq!(page.instance_id, successor_pid);
        assert_eq!(page.pid, supervisor_status.pid.unwrap());
        assert_eq!(page.port, successor_port);
        let _ = host.stop().await;
        if host.adopted_run().is_some() {
            let token = inst.registry.runner_handle("alpha").await.unwrap().token();
            let _ = inst.registry.stop_generation("alpha", token).await;
        }
        assert!(supervisor_alive, "the newer supervisor successor must not be stopped by the old adopted restart");
        assert_eq!(backend, Some(successor_port));
    }

    /// A later failed update restarts the build that was actually running, not the older pin
    /// that an earlier successful update deliberately left untouched on disk.
    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r4986974424_later_failed_update_does_not_downgrade_running_build() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, _id_b) = desktop_start_rig(&t).await;
        let feed = rv_update_feed();
        let _env = rv_github(&feed);
        let matched = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched, None).await.expect("alpha starts pinned b100");
        let first = crate::real::engupd::rv_accept_run_update(
            &app, &exact_llama_handle(&app), "r498697-first-b200", plinth_engines::EngineId::LlamaCpp,
            Arc::new(std::sync::atomic::AtomicBool::new(false)), true,
            plinth_engines::host::IfRunning::StopUpdateRestart, None,
        ).await.expect("the first update reports");
        assert_eq!(first["outcome"], "updated");
        assert_eq!(host.running().unwrap().build.version, "b200");
        assert_eq!(host.running().unwrap().options.build.unwrap().version, "b200");

        // Force the second independent update check to see the newer broken feed rather than
        // the first check's 24-hour saved answer.
        let _ = std::fs::remove_dir_all(lib.root().join("cache/updates"));
        feed.set(201, "noversion");
        let second = crate::real::engupd::rv_accept_run_update(
            &app, &exact_llama_handle(&app), "r498697-second-b201-fails", plinth_engines::EngineId::LlamaCpp,
            Arc::new(std::sync::atomic::AtomicBool::new(false)), true,
            plinth_engines::host::IfRunning::StopUpdateRestart, None,
        ).await.expect("the failed later update reports");
        let running = host.running().expect("the pre-update b200 process is restarted");
        let page = app.instance.lock().unwrap().clone();
        let runner = inst.registry.runner_handle("alpha").await.unwrap();
        eprintln!("R498697_DOWNGRADE second={second} running_build={:?} options_build={:?} active={} page=({}/{}/{}) backend={:?}", running.build.version, running.options.build.as_ref().map(|b| b.version.as_str()), rv_active_version(&lib), page.state, page.pid, page.instance_id, host.gateway.backend().map(|b| b.port));
        assert_eq!(second["outcome"], "failed");
        assert_eq!(running.build.version, "b200", "the failed later update must not downgrade to the old saved pin");
        assert_eq!(running.options.build.as_ref().map(|b| b.version.as_str()), Some("b200"));
        assert_eq!(rv_active_version(&lib), "b200-cpu");
        assert_eq!(page.state, "running");
        assert_eq!(page.pid, runner.view().pid.unwrap());
        assert_eq!(page.instance_id, running.instance);
        assert_eq!(host.gateway.backend().map(|b| b.port), Some(running.port));
        assert_eq!(inst.store.get("alpha").unwrap().engine.version.as_deref(), Some("b100"), "the saved pin is still unchanged");
        let token = runner.token();
        let _ = inst.registry.stop_generation("alpha", token).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r498_a553_update_restart_success_build_route_page_and_original_pin() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_start_rig(&t).await;
        let store = plinth_engines::modelmeta::ModelStore::new(&lib);
        let manual = lib.root().join("models/local/alpha/main/mmproj-manual.gguf");
        std::fs::write(&manual, arch_gguf_bytes("clip", "update restart projector")).unwrap();
        store.set_mmproj(&id_a, plinth_engines::modelmeta::MmprojSetting::File { file: "local/alpha/main/mmproj-manual.gguf".into() }).unwrap();
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts pinned b100");
        let token = inst.registry.runner_handle("alpha").await.unwrap().token();
        let stopped = inst.registry.stop_generation("alpha", token).await.unwrap();
        assert!(stopped.error.is_none());
        let new_dir = lib.root().join("engines/llama_cpp/b200-cpu");
        std::fs::create_dir_all(&new_dir).unwrap();
        std::fs::copy(plinth_engines::contract::fake::helper_executable(), new_dir.join("llama-server.exe")).unwrap();
        std::fs::write(new_dir.join("engine.json"), serde_json::to_vec(&json!({
            "engine": "llama_cpp", "version": "b200", "backend": "cpu", "commit": null, "mode": "downloaded",
            "external_dir": null, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })).unwrap()).unwrap();
        start_adopted_inner_with_follow_active(&app, None, &matched_a, None, true).await.expect("update restart follows b200");
        let running = host.running().unwrap();
        let runner = inst.registry.runner_handle("alpha").await.unwrap();
        let page = app.instance.lock().unwrap().clone();
        let backend = host.gateway.backend().map(|b| b.port);
        let facts = crate::real::chat::run_facts(&app, &page).await;
        eprintln!("R498_A553_UPDATE_SUCCESS build={} page_state={} page_pid={} page_token={} backend={backend:?} mmproj={:?} images={} persisted_follow_active={}",
            running.build.version, page.state, page.pid, page.instance_id, page.mmproj, facts.images, inst.store.get("alpha").unwrap().engine.follow_active);
        assert_eq!(running.build.version, "b200");
        assert_eq!(page.state, "running");
        assert_eq!(page.pid, runner.view().pid.unwrap());
        assert_eq!(page.instance_id, running.instance);
        assert_eq!(backend, Some(running.port));
        assert_eq!(page.mmproj, Some(plinth_engines::MmprojChoice::File(manual)));
        assert!(facts.images, "the real prepared projector still accepts PNG input");
        assert_eq!(running.options.build.as_ref().map(|b| b.version.as_str()), Some("b200"), "benchmark metadata must not mix the old pin with the new running build");
        assert!(!inst.store.get("alpha").unwrap().engine.follow_active, "the persisted original pin is not rewritten");
        let token = runner.token();
        let stopped = inst.registry.stop_generation("alpha", token).await.unwrap();
        assert!(stopped.error.is_none());

        start_adopted_inner(&app, None, &matched_a, None).await.expect("ordinary start uses the original pin again");
        assert_eq!(host.running().unwrap().build.version, "b100");
        let token = inst.registry.runner_handle("alpha").await.unwrap().token();
        let stopped = inst.registry.stop_generation("alpha", token).await.unwrap();
        assert!(stopped.error.is_none());
        let matched_b = match_instance_for(&lib.root(), "local/beta", "beta.gguf", None, Some(&id_b)).await.expect("beta matches");
        start_adopted_inner(&app, None, &matched_b, None).await.expect("successor beta starts after the update restart");
        assert_eq!(host.running().unwrap().alias, "beta");
        assert_eq!(app.instance.lock().unwrap().state, "running");
        let token = inst.registry.runner_handle("beta").await.unwrap().token();
        let _ = inst.registry.stop_generation("beta", token).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r498_a553_update_restart_failure_keeps_pin_and_allows_successor() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_start_rig(&t).await;
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts pinned b100");
        let token = inst.registry.runner_handle("alpha").await.unwrap().token();
        let stopped = inst.registry.stop_generation("alpha", token).await.unwrap();
        assert!(stopped.error.is_none());
        // The updated active record is unusable: its executable is absent. Restart must fail
        // truthfully instead of claiming running or deleting the original pin.
        let bad_dir = lib.root().join("engines/llama_cpp/b200-cpu");
        std::fs::create_dir_all(&bad_dir).unwrap();
        std::fs::write(bad_dir.join("engine.json"), serde_json::to_vec(&json!({
            "engine": "llama_cpp", "version": "b200", "backend": "cpu", "commit": null, "mode": "downloaded",
            "external_dir": null, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })).unwrap()).unwrap();
        let model = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let bytes = std::fs::read(&model).unwrap();
        std::fs::remove_file(&model).unwrap();
        let err = start_adopted_inner_with_follow_active(&app, None, &matched_a, None, true).await.expect_err("the new active build cannot restart");
        let page_err = app.instance.lock().unwrap().clone();
        eprintln!("R498_A553_UPDATE_FAILURE error={} page_state={} page_pid={} persisted_follow_active={} b100_exe_exists={}", err.english(), page_err.state, page_err.pid, inst.store.get("alpha").unwrap().engine.follow_active, bad_dir.join("llama-server.exe").exists());
        assert_eq!(page_err.state, "error", "restart failure is not misreported as stopped or running");
        assert_eq!(page_err.pid, 0);
        assert_eq!(page_err.port, 0);
        assert!(page_err.instance_id.is_empty());
        assert!(host.running().is_none() && host.gateway.backend().is_none());
        assert!(!inst.store.get("alpha").unwrap().engine.follow_active, "failed restart does not rewrite the original pin");

        std::fs::write(&model, &bytes).unwrap();
        start_adopted_inner(&app, None, &matched_a, None).await.expect("original pin recovers after restart failure");
        assert_eq!(host.running().unwrap().build.version, "b100");
        let token = inst.registry.runner_handle("alpha").await.unwrap().token();
        let stopped = inst.registry.stop_generation("alpha", token).await.unwrap();
        assert!(stopped.error.is_none());
        let matched_b = match_instance_for(&lib.root(), "local/beta", "beta.gguf", None, Some(&id_b)).await.expect("beta matches");
        start_adopted_inner(&app, None, &matched_b, None).await.expect("successor beta is not blocked by the old restart failure");
        assert_eq!(host.running().unwrap().alias, "beta");
        assert_eq!(app.instance.lock().unwrap().state, "running");
        let token = inst.registry.runner_handle("beta").await.unwrap().token();
        let _ = inst.registry.stop_generation("beta", token).await;
    }

    fn rv_accept_pid_alive(pid: u32) -> bool {
        #[cfg(windows)]
        {
            plinth_engines::job::process_alive(pid)
        }
        #[cfg(target_os = "linux")]
        {
            std::path::Path::new(&format!("/proc/{pid}")).exists()
        }
        #[cfg(all(unix, not(target_os = "linux")))]
        {
            unsafe extern "C" { fn kill(pid: i32, sig: i32) -> i32; }
            let r = unsafe { kill(pid as i32, 0) };
            r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(1)
        }
    }

    /// r4987800865 (Codex P2 on a3063a66): a failed adopted update restart must not let its
    /// cleanup erase a healthy successor published after the ownership check. A synchronization
    /// barrier pauses the failed cleanup between the successor check and the clears; a real
    /// desktop start publishes beta during that window. Afterwards the successor's PID, token,
    /// route, page and real process must all survive, including after the adopted sync pass.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r4987800865_failed_restart_cleanup_keeps_successor_pid_token_route_page_and_process() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_start_rig(&t).await;
        let handle = exact_llama_handle(&app);
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        let matched_b = match_instance_for(&lib.root(), "local/beta", "beta.gguf", None, Some(&id_b)).await.expect("beta matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts adopted on b100");
        let runner_a = inst.registry.runner_handle("alpha").await.unwrap();
        let stop_a = inst.registry.stop_generation("alpha", runner_a.token()).await.unwrap();
        assert!(stop_a.error.is_none(), "old adopted alpha stops before the restart attempt");
        wait_until(|| host.adopted_run().is_none() && host.running().is_none(), Duration::from_secs(15), "alpha publication clears").await;

        // The restart check fails: the model file vanished before the adopted restart prepares.
        let model_a = lib.root().join("models").join(id_a.replace('/', std::path::MAIN_SEPARATOR_STR));
        let bytes_a = std::fs::read(&model_a).unwrap();
        std::fs::remove_file(&model_a).unwrap();

        let gate = app.test_gate("engupd.failed_cleanup.after_successor_check");
        let previous = plinth_engines::types::BuildRef {
            engine: plinth_engines::EngineId::LlamaCpp,
            version: "b100".into(),
            backend: plinth_engines::types::Backend::Cpu,
        };
        let task = tokio::spawn({
            let app = app.clone();
            let matched_a = matched_a.clone();
            async move {
                start_adopted_inner_for_update(&app, None, &matched_a, None, true, true, Some(previous)).await
            }
        });
        tokio::time::timeout(Duration::from_secs(20), gate.reached()).await.expect("failed restart paused after successor check");
        assert!(host.running().is_none(), "no successor is published when the ownership check runs");

        // Healthy successor wins the freed switch/host locks during the failed-restart gap.
        start_adopted_inner(&app, None, &matched_b, None).await.expect("healthy beta successor starts and publishes");
        let running_b = host.running().expect("beta is published");
        let runner_b = inst.registry.runner_handle("beta").await.unwrap();
        let token_b = runner_b.token();
        let pid_b = runner_b.view().pid.expect("beta pid");
        let port_b = running_b.port;
        let page_before = app.instance.lock().unwrap().clone();
        assert_eq!(page_before.state, "running");
        assert_eq!(page_before.alias, "beta");
        assert_eq!(page_before.pid, pid_b);
        assert_eq!(page_before.port, port_b);
        assert_eq!(page_before.instance_id, running_b.instance);

        gate.open();
        let err = tokio::time::timeout(Duration::from_secs(20), task).await.expect("failed restart task joins").expect("join").expect_err("missing model fails the restart");
        assert_eq!(err.coded.code, Code::ModelFilesMissing);

        // The real update path runs the adopted sync pass after the restart returns; include it.
        crate::real::engupd::rv_accept_sync_instance(&app, &handle, &host, true).await;
        let page_after = app.instance.lock().unwrap().clone();
        let running_after = host.running();
        let backend_after = host.gateway.backend().map(|b| b.port);
        let token_after = runner_b.token();
        let successor_alive = rv_accept_pid_alive(pid_b);
        let summary = format!(
            "err={:?} successor_pid={} successor_token={:?} token_after={:?} alive={} page_before=(state={} alias={} pid={} port={} token={} started_ms={}) page_after=(state={} alias={} pid={} port={} token={} started_ms={}) running_after=(alias={:?} inst={:?} port={:?}) backend_after={backend_after:?}",
            err.coded.code, pid_b, token_b, token_after, successor_alive,
            page_before.state, page_before.alias, page_before.pid, page_before.port, page_before.instance_id, page_before.started_ms,
            page_after.state, page_after.alias, page_after.pid, page_after.port, page_after.instance_id, page_after.started_ms,
            running_after.as_ref().map(|r| r.alias.clone()), running_after.as_ref().map(|r| r.instance.clone()), running_after.as_ref().map(|r| r.port),
        );
        eprintln!("R4987800865 {summary}");

        // Clean up the fixture's real children before asserting.
        let _ = inst.registry.stop_generation("beta", token_b).await;
        let _ = host.stop().await;
        let _ = std::fs::write(&model_a, &bytes_a);

        assert!(successor_alive, "successor real process must stay alive: {summary}");
        assert_eq!(token_after, token_b, "successor runner token must not change: {summary}");
        let running_after = running_after.expect("successor stays published on the host");
        assert_eq!(running_after.alias, "beta", "{summary}");
        assert_eq!(running_after.instance, running_b.instance, "host publication token must stay the successor's: {summary}");
        assert_eq!(running_after.port, port_b, "{summary}");
        assert_eq!(backend_after, Some(port_b), "gateway route must stay on the successor: {summary}");
        assert_eq!(page_after.state, "running", "failed restart cleanup must not overwrite the successor page: {summary}");
        assert_eq!(page_after.alias, "beta", "{summary}");
        assert_eq!(page_after.pid, pid_b, "page PID must still be the successor's real PID: {summary}");
        assert_eq!(page_after.port, port_b, "{summary}");
        assert_eq!(page_after.instance_id, running_b.instance, "page instance token must stay the successor's: {summary}");
        assert_eq!(page_after.started_ms, page_before.started_ms, "page start metadata must survive: {summary}");
    }

    /// r4987800867 (Codex P2 on a3063a66): with routing enabled, update pinned alpha from
    /// b100 to b200, start beta without stopping alpha, then take alpha back through the
    /// AlreadyRunning path. The published run/benchmark metadata must keep the actual b200
    /// build while the saved pin stays b100; a later failed update must restore b200, not
    /// downgrade to b100. Windows uses the real update feed (zip package).
    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r4987800867_routing_already_running_keeps_b200_metadata_and_failed_update_does_not_downgrade() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_routing_rig(&t).await;
        let feed = rv_update_feed();
        let _env = rv_github(&feed);
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        let matched_b = match_instance_for(&lib.root(), "local/beta", "beta.gguf", None, Some(&id_b)).await.expect("beta matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts pinned b100");
        let first = crate::real::engupd::rv_accept_run_update(
            &app, &exact_llama_handle(&app), "r4987800867-first-b200", plinth_engines::EngineId::LlamaCpp,
            Arc::new(std::sync::atomic::AtomicBool::new(false)), true,
            plinth_engines::host::IfRunning::StopUpdateRestart, None,
        ).await.expect("first update reports");
        let running_b200 = host.running().expect("alpha restarts on b200");
        let runner_b200 = inst.registry.runner_handle("alpha").await.unwrap();
        let token_b200 = runner_b200.token();
        let pid_b200 = runner_b200.view().pid.expect("alpha b200 pid");
        let port_b200 = running_b200.port;
        let first_outcome = first["outcome"].as_str().unwrap_or("?").to_string();

        // Routing: start beta while alpha keeps running in the registry.
        let beta_out = crate::real::cmds::instances_start_inner(&app, None, "beta").await;
        let beta_started = beta_out.is_ok();
        let alpha_alive_after_beta = rv_accept_pid_alive(pid_b200);
        let alpha_token_after_beta = runner_b200.token();

        // AlreadyRunning takeover of alpha (same process/token): metadata must use b200.
        let takeover = crate::real::cmds::instances_start_inner(&app, None, "alpha").await;
        let takeover_ok = takeover.is_ok();
        let running_takeover = host.running();
        let takeover_build = running_takeover.as_ref().map(|r| r.build.version.clone());
        let takeover_options_build = running_takeover.as_ref().and_then(|r| r.options.build.as_ref().map(|b| b.version.clone()));
        let takeover_port = running_takeover.as_ref().map(|r| r.port);
        let takeover_backend = host.gateway.backend().map(|b| b.port);
        let page_takeover = app.instance.lock().unwrap().clone();
        let runner_takeover = inst.registry.runner_handle("alpha").await.unwrap();
        let takeover_token = runner_takeover.token();
        let takeover_pid = runner_takeover.view().pid;
        let pin_after_takeover = inst.store.get("alpha").unwrap().engine.version.clone();

        // Later failed update (b201 has no version): the build actually running before this
        // update is b200, so recovery must restart b200, not the old pin b100.
        let _ = std::fs::remove_dir_all(lib.root().join("cache/updates"));
        feed.set(201, "noversion");
        let second = crate::real::engupd::rv_accept_run_update(
            &app, &exact_llama_handle(&app), "r4987800867-second-b201-fails", plinth_engines::EngineId::LlamaCpp,
            Arc::new(std::sync::atomic::AtomicBool::new(false)), true,
            plinth_engines::host::IfRunning::StopUpdateRestart, None,
        ).await;
        let second_outcome = second.as_ref().map(|v| v["outcome"].as_str().unwrap_or("?").to_string()).unwrap_or_else(|e| format!("error:{:?}", e.coded.code));
        let running_after_fail = host.running();
        let after_build = running_after_fail.as_ref().map(|r| r.build.version.clone());
        let after_options_build = running_after_fail.as_ref().and_then(|r| r.options.build.as_ref().map(|b| b.version.clone()));
        let after_alias = running_after_fail.as_ref().map(|r| r.alias.clone());
        let after_instance = running_after_fail.as_ref().map(|r| r.instance.clone());
        let after_port = running_after_fail.as_ref().map(|r| r.port);
        let after_runner = inst.registry.runner_handle("alpha").await;
        let after_runner_pid = after_runner.as_ref().and_then(|r| r.view().pid);
        let after_token = after_runner.as_ref().map(|r| r.token());
        let page_after = app.instance.lock().unwrap().clone();
        let backend_after = host.gateway.backend().map(|b| b.port);
        let active_after = rv_active_version(&lib);
        let pin_after_fail = inst.store.get("alpha").unwrap().engine.version.clone();
        let alive_after_fail = after_runner_pid.is_some_and(rv_accept_pid_alive);
        let summary = format!(
            "first_outcome={first_outcome} initial_build={} initial_options_build={:?} beta_started={beta_started} alpha_alive_after_beta={alpha_alive_after_beta} alpha_token_same_after_beta={} takeover_ok={takeover_ok} takeover_build={takeover_build:?} takeover_options_build={takeover_options_build:?} takeover_port={takeover_port:?} takeover_backend={takeover_backend:?} takeover_token={takeover_token:?} takeover_pid={takeover_pid:?} page_takeover=(state={} alias={} pid={} port={} token={}) pin_after_takeover={pin_after_takeover:?} second_outcome={second_outcome} after_build={after_build:?} after_options_build={after_options_build:?} after_alias={after_alias:?} after_runner_pid={after_runner_pid:?} after_token={after_token:?} page_after=(state={} alias={} pid={} port={} token={}) backend_after={backend_after:?} active_after={active_after} pin_after_fail={pin_after_fail:?} alive_after_fail={alive_after_fail}",
            running_b200.build.version, running_b200.options.build.as_ref().map(|b| b.version.as_str()),
            alpha_token_after_beta == token_b200,
            page_takeover.state, page_takeover.alias, page_takeover.pid, page_takeover.port, page_takeover.instance_id,
            page_after.state, page_after.alias, page_after.pid, page_after.port, page_after.instance_id,
        );
        eprintln!("R4987800867 {summary}");

        // Ordinary start after stopping the updated run must use the unchanged pin b100.
        if let Some(r) = inst.registry.runner_handle("alpha").await {
            let _ = inst.registry.stop_generation("alpha", r.token()).await;
        }
        wait_until(|| host.adopted_run().is_none() && host.running().is_none(), Duration::from_secs(15), "alpha clear before pin start").await;
        let ordinary = start_adopted_inner(&app, None, &matched_a, None).await;
        let ordinary_build = host.running().map(|r| r.build.version);
        let ordinary_pin = inst.store.get("alpha").unwrap().engine.version.clone();
        if let Some(r) = inst.registry.runner_handle("alpha").await { let _ = inst.registry.stop_generation("alpha", r.token()).await; }
        let _ = crate::real::cmds::instances_stop_inner(&app, None, "beta").await;
        let _ = host.stop().await;

        assert_eq!(first_outcome, "updated", "{summary}");
        assert_eq!(running_b200.build.version, "b200", "first update runs b200: {summary}");
        assert_eq!(running_b200.options.build.as_ref().map(|b| b.version.as_str()), Some("b200"), "first update benchmark metadata is b200: {summary}");
        assert_eq!(inst.store.get("alpha").unwrap().engine.version.as_deref(), Some("b100"), "saved pin stays b100: {summary}");
        assert!(beta_started, "beta starts in routing mode: {summary}");
        assert!(alpha_alive_after_beta, "alpha process stays alive when beta starts: {summary}");
        assert_eq!(alpha_token_after_beta, token_b200, "beta start does not replace alpha token: {summary}");
        assert!(takeover_ok, "AlreadyRunning alpha takeover succeeds: {summary}");
        assert_eq!(takeover_token, token_b200, "AlreadyRunning takeover does not restart alpha: {summary}");
        assert_eq!(takeover_pid, Some(pid_b200), "AlreadyRunning takeover keeps alpha PID: {summary}");
        assert_eq!(takeover_build.as_deref(), Some("b200"), "takeover RunInfo.build keeps actual b200: {summary}");
        assert_eq!(takeover_options_build.as_deref(), Some("b200"), "takeover RunInfo.options.build keeps actual b200: {summary}");
        assert_eq!(takeover_port, Some(port_b200), "{summary}");
        assert_eq!(takeover_backend, Some(port_b200), "{summary}");
        assert_eq!(page_takeover.state, "running", "{summary}");
        assert_eq!(page_takeover.alias, "alpha", "{summary}");
        assert_eq!(page_takeover.pid, pid_b200, "{summary}");
        assert_eq!(page_takeover.port, port_b200, "{summary}");
        assert_eq!(page_takeover.instance_id, running_takeover.as_ref().unwrap().instance, "the page uses the new host publication token, not the old host generation: {summary}");
        assert_eq!(pin_after_takeover.as_deref(), Some("b100"), "saved pin separation stays b100: {summary}");
        assert_eq!(second_outcome, "failed", "later b201 update fails as configured: {summary}");
        assert_eq!(after_build.as_deref(), Some("b200"), "later failed update recovers actual b200, not b100: {summary}");
        assert_eq!(after_options_build.as_deref(), Some("b200"), "recovered benchmark metadata is b200: {summary}");
        assert_eq!(after_alias.as_deref(), Some("alpha"), "{summary}");
        assert!(after_runner_pid.is_some(), "recovered alpha process exists: {summary}");
        assert_eq!(page_after.state, "running", "{summary}");
        assert_eq!(page_after.alias, "alpha", "{summary}");
        assert_eq!(page_after.pid, after_runner_pid.unwrap_or(0), "{summary}");
        assert_eq!(page_after.instance_id, after_instance.unwrap_or_default(), "{summary}");
        assert_eq!(backend_after, after_port, "{summary}");
        assert_eq!(active_after, "b200-cpu", "{summary}");
        assert_eq!(pin_after_fail.as_deref(), Some("b100"), "saved pin stays b100 after failed update: {summary}");
        assert!(alive_after_fail, "recovered process is alive: {summary}");
        assert!(ordinary.is_ok(), "ordinary start with saved pin succeeds: {summary}");
        assert_eq!(ordinary_build.as_deref(), Some("b100"), "ordinary start uses the unchanged b100 pin: {summary}");
        assert_eq!(ordinary_pin.as_deref(), Some("b100"), "{summary}");
    }

    /// Linux/WSL companion for r4987800867: reproduce the routed update state via the same
    /// follow-active adopted start (the update feed package in the product test is Windows-only),
    /// then verify beta routing and the AlreadyRunning alpha takeover snapshot.
    #[cfg(not(windows))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r4987800867_routing_already_running_keeps_actual_build_snapshot_linux() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, inst, host, id_a, id_b) = desktop_routing_rig(&t).await;
        let matched_a = match_instance_for(&lib.root(), "local/alpha", "alpha.gguf", None, Some(&id_a)).await.expect("alpha matches");
        let matched_b = match_instance_for(&lib.root(), "local/beta", "beta.gguf", None, Some(&id_b)).await.expect("beta matches");
        start_adopted_inner(&app, None, &matched_a, None).await.expect("alpha starts pinned b100");
        let runner_a = inst.registry.runner_handle("alpha").await.unwrap();
        let stop = inst.registry.stop_generation("alpha", runner_a.token()).await.unwrap();
        assert!(stop.error.is_none());
        wait_until(|| host.adopted_run().is_none() && host.running().is_none(), Duration::from_secs(15), "alpha clears before follow-active start").await;
        let new_dir = lib.root().join("engines/llama_cpp/b200-cpu");
        std::fs::create_dir_all(&new_dir).unwrap();
        std::fs::copy(plinth_engines::contract::fake::helper_executable(), new_dir.join("llama-server.exe")).unwrap();
        std::fs::write(new_dir.join("engine.json"), serde_json::to_vec(&json!({
            "engine": "llama_cpp", "version": "b200", "backend": "cpu", "commit": null, "mode": "downloaded",
            "external_dir": null, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })).unwrap()).unwrap();
        plinth_engines::active::write(&lib, plinth_engines::EngineId::LlamaCpp, "b200-cpu", Some("b100-cpu"), "probe").unwrap();
        start_adopted_inner_with_follow_active(&app, None, &matched_a, None, true).await.expect("alpha follows active b200");
        let running_b200 = host.running().expect("alpha runs b200");
        let runner_b200 = inst.registry.runner_handle("alpha").await.unwrap();
        let token_b200 = runner_b200.token();
        let pid_b200 = runner_b200.view().pid.expect("alpha pid");
        let port_b200 = running_b200.port;
        crate::real::cmds::instances_start_inner(&app, None, "beta").await.expect("beta starts routed");
        let alpha_alive = rv_accept_pid_alive(pid_b200);
        crate::real::cmds::instances_start_inner(&app, None, "alpha").await.expect("alpha AlreadyRunning takeover");
        let running_takeover = host.running();
        let takeover_build = running_takeover.as_ref().map(|r| r.build.version.clone());
        let takeover_options_build = running_takeover.as_ref().and_then(|r| r.options.build.as_ref().map(|b| b.version.clone()));
        let takeover_port = running_takeover.as_ref().map(|r| r.port);
        let takeover_backend = host.gateway.backend().map(|b| b.port);
        let page = app.instance.lock().unwrap().clone();
        let runner_takeover = inst.registry.runner_handle("alpha").await.unwrap();
        let token_after = runner_takeover.token();
        let pin = inst.store.get("alpha").unwrap().engine.version.clone();
        let summary = format!(
            "initial_build={} initial_options_build={:?} alive_after_beta={alpha_alive} takeover_build={takeover_build:?} takeover_options_build={takeover_options_build:?} takeover_port={takeover_port:?} takeover_backend={takeover_backend:?} token_same={} page=(state={} alias={} pid={} port={} token={}) pin={pin:?}",
            running_b200.build.version, running_b200.options.build.as_ref().map(|b| b.version.as_str()),
            token_after == token_b200, page.state, page.alias, page.pid, page.port, page.instance_id,
        );
        eprintln!("R4987800867_LINUX {summary}");
        let _ = inst.registry.stop_generation("alpha", token_b200).await;
        let _ = crate::real::cmds::instances_stop_inner(&app, None, "beta").await;
        let _ = host.stop().await;
        assert_eq!(running_b200.build.version, "b200", "{summary}");
        assert!(alpha_alive, "{summary}");
        assert_eq!(token_after, token_b200, "AlreadyRunning keeps token: {summary}");
        assert_eq!(takeover_build.as_deref(), Some("b200"), "takeover keeps actual b200 build: {summary}");
        assert_eq!(takeover_options_build.as_deref(), Some("b200"), "takeover keeps actual b200 options.build: {summary}");
        assert_eq!(takeover_port, Some(port_b200), "{summary}");
        assert_eq!(takeover_backend, Some(port_b200), "{summary}");
        assert_eq!(page.state, "running", "{summary}");
        assert_eq!(page.alias, "alpha", "{summary}");
        assert_eq!(page.pid, pid_b200, "{summary}");
        assert_eq!(page.port, port_b200, "{summary}");
        assert_eq!(page.instance_id, running_takeover.as_ref().unwrap().instance, "the page uses the new host publication token: {summary}");
        assert_eq!(pin.as_deref(), Some("b100"), "saved pin remains b100: {summary}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn workbench_llama_routes_the_approved_launch_and_stops_its_exact_runner() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, layer, host, _, _) = desktop_routing_rig(&t).await;
        *app.ui.lock().unwrap() = json!({"notifications": false});
        *app.hw.lock().unwrap() = Some(Arc::new(plinth_runtime::HardwareProfile {
            cpu: None, memory: Some(plinth_runtime::hardware::MemoryInfo { total_bytes: 32 << 30, free_bytes: 16 << 30 }),
            gpus: vec![], cuda_driver_version: None, volumes: vec![], os: None,
            summary: Default::default(), notes: vec![], probe_ms: 0,
        }));
        let handle = exact_llama_handle(&app);
        projector_fake_llama_build(lib.root());
        let exe = lib.root().join("engines/llama_cpp/b12971-cpu").join(plinth_engines::llama_cpp::builds::server_exe_name());
        std::fs::copy(plinth_engines::contract::fake::helper_executable(), &exe).unwrap();
        let id = "local/work/imported/Model.gguf";
        let path = lib.root().join("models").join(id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, arch_gguf_bytes("llama", "Work")).unwrap();
        let req = PlanReq {
            repo: "local/work".into(), file: Some("Model.gguf".into()), engine: Some("llama_cpp".into()),
            library_root: Some(lib.root().to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id: Some(id.into()), download_projector: false,
        };
        let plan = plan_exact_llama_cpp(&app, &req, lib.root(), &plinth_engines::HardwareFacts::default(),
            &app.hardware().await).await.unwrap();
        let approved = plan["resolved_shards"].as_array().unwrap().clone();
        assert_eq!(approved.len(), 1);
        assert_eq!(Path::new(approved[0]["path"].as_str().unwrap()), path);
        assert!(same_file::is_same_file(approved[0]["path"].as_str().unwrap(), &path).unwrap());
        let mut default = layer.store.get("alpha").unwrap();
        default.alias = "default".into();
        default.launch.context = Some(2048);
        layer.registry.create(default).await.unwrap();
        let presets = || ["default", "alpha", "beta"].map(|a| std::fs::read(layer.store.path(a).unwrap()).unwrap());
        let before = presets();
        let start = || engine::start_instance_approved_checked(
            &app, &handle, "local/work", "Model.gguf", "llama_cpp",
            json!({"preset":"balanced","devices":"cpu","ctx":1024}), None, None, None, Some(id), Some(&approved));
        start().await.unwrap_or_else(|u| panic!("{}",u.english()));
        let page = app.instance.lock().unwrap().clone();
        let adopted = host.adopted_run();
        eprintln!("workbench running pid={} alias={} registry={} supervisor={}", page.pid, page.alias, adopted.is_some(), host.supervisor.status().await.is_some());
        if adopted.is_none() {
            engine::stop_instance_locked_inner(&app, None).await.unwrap();
            panic!("the workbench launch bypassed the registry");
        }
        let ad = adopted.unwrap();
        let runner = layer.registry.runner_handle(&ad.alias).await.unwrap();
        assert_eq!(ad.runner_token(), runner.token());
        assert_eq!(runner.view().pid, Some(page.pid));
        assert_eq!(page.library_id.as_deref(), Some(id));
        assert_eq!(page.ctx, 1024);
        assert_eq!(page.alias, ad.alias);
        assert_eq!(v1_chat(host.gateway.addr().port(), &ad.alias).await.0, 200);
        start().await.unwrap();
        assert_eq!(host.adopted_run(), Some(ad.clone()));
        assert_eq!(runner.view().pid, Some(page.pid));
        assert!(host.supervisor.status().await.is_none());
        assert_eq!(host.running().unwrap().options.mmproj, Some(plinth_engines::MmprojChoice::Off));

        let mut wrong = approved.clone();
        wrong[0]["sha256"] = json!("0".repeat(64));
        let err = engine::start_instance_approved_checked(
            &app, &handle, "local/work", "Model.gguf", "llama_cpp", json!({"ctx":2048}),
            None, None, None, Some(id), Some(&wrong)).await.unwrap_err();
        assert_eq!(err.coded.code, Code::PlanInputChanged);
        assert_eq!(host.adopted_run(), Some(ad.clone()));
        assert_eq!(runner.view().pid, Some(page.pid));

        // Auto(None) cannot authorize Auto(Some), even with unchanged main weights.
        let projector = path.with_file_name("mmproj-F16.gguf");
        std::fs::write(&projector, arch_gguf_bytes("clip", "mmproj")).unwrap();
        start().await.unwrap();
        let vision = host.adopted_run().unwrap();
        assert_ne!(vision.alias, ad.alias);
        let projected = Some(plinth_engines::MmprojChoice::File(projector.clone()));
        assert_eq!(app.instance.lock().unwrap().mmproj, projected);
        assert_eq!(host.running().unwrap().options.mmproj, projected);
        assert_eq!(runner.view().pid, Some(page.pid));
        assert!(plinth_engines::mtp::maintenance_lock(&projector).is_err());
        let vision_runner = layer.registry.runner_handle(&vision.alias).await.unwrap();
        let vision_pid = vision_runner.view().pid.unwrap();

        let store = plinth_engines::modelmeta::ModelStore::new(&lib);
        store.set_mmproj(id, plinth_engines::modelmeta::MmprojSetting::File {
            file: "local/work/imported/mmproj-F16.gguf".into(),
        }).unwrap();
        start().await.unwrap();
        let explicit = host.adopted_run().unwrap();
        assert_ne!(explicit.alias, vision.alias, "explicit File and Auto must remain distinct");
        assert_eq!(host.running().unwrap().options.mmproj, projected);
        engine::stop_instance_locked_inner(&app, None).await.unwrap();

        store.set_mmproj(id, plinth_engines::modelmeta::MmprojSetting::Off).unwrap();
        let mut profile = plinth_engines::modelmeta::LaunchProfile::new("chosen");
        profile.context = Some(1536);
        profile.tuning.devices = Some(Devices::Cpu);
        profile.alias = Some("chosen-work".into());
        store.save_profile(id, profile.clone()).unwrap();
        let named = || engine::start_instance_approved_checked(&app, &handle, "local/work", "Model.gguf",
            "llama_cpp", json!({"ctx":512}), Some("chosen".into()), None, None, Some(id), Some(&approved));
        named().await.unwrap();
        let selected = host.adopted_run().unwrap();
        assert_ne!(selected.alias, vision.alias);
        let info = host.running().unwrap();
        assert_eq!(info.options.context, Some(1536));
        assert_eq!(info.options.mmproj, Some(plinth_engines::MmprojChoice::Off));
        assert_eq!(app.instance.lock().unwrap().profile, "chosen");
        assert_eq!(v1_chat(host.gateway.addr().port(), "chosen-work").await.0, 200);
        let selected_pid = app.instance.lock().unwrap().pid;
        profile.context = Some(3072);
        store.save_profile(id, profile.clone()).unwrap();
        named().await.unwrap();
        let edited = host.adopted_run().unwrap();
        assert_ne!(edited.alias, selected.alias);
        assert!(!rv_accept_pid_alive(selected_pid));
        assert!(layer.registry.get(&selected.alias).await.is_none());
        assert_eq!(v1_chat(host.gateway.addr().port(), "chosen-work").await.0, 200);
        assert_eq!(host.running().unwrap().options.context, Some(3072));
        assert_eq!(store.get(id).unwrap().profile("chosen"), Some(&profile));
        engine::stop_instance_locked_inner(&app, None).await.unwrap();

        // Take over the already-running projection, with the same child and a new host generation.
        store.set_mmproj(id, plinth_engines::modelmeta::MmprojSetting::Auto).unwrap();
        start().await.unwrap();
        let takeover = host.adopted_run().unwrap();
        assert_eq!(takeover.runner_token(), vision.runner_token());
        assert_ne!(takeover.generation, vision.generation);
        assert_eq!(app.instance.lock().unwrap().pid, vision_pid);
        assert!(!host.clear_adopted_generation(vision.generation, plinth_engines::host::Ended::Stopped));
        assert_eq!(host.adopted_run(), Some(takeover));
        crate::real::cmds::instances_stop_inner(&app, None, &ad.alias).await.unwrap();
        assert!(!runner.view().is_published());
        assert!(!rv_accept_pid_alive(page.pid));
        assert_eq!(app.instance.lock().unwrap().pid, vision_pid);
        engine::stop_instance_locked_inner(&app, None).await.unwrap();
        assert!(host.adopted_run().is_none());
        assert!(!rv_accept_pid_alive(vision_pid));
        // Repeat the same numeric generation on another runner. A delayed stop for
        // the retired route cannot wall the replacement; a real cleanup failure can.
        let gate = app.test_gate("workbench.registered");
        let inject = async {
            tokio::time::timeout(Duration::from_secs(20), gate.reached()).await.unwrap();
            let replacement = layer.registry.runner_handle(&vision.alias).await.unwrap();
            replacement.fail_next_job_query_for_tests(Duration::from_secs(6));
            replacement.set_stop_confirm_margin_for_tests(Duration::from_millis(200));
            gate.open();
        };
        let (result, _) = tokio::join!(start(), inject);
        result.unwrap();
        let replacement = host.adopted_run().unwrap();
        assert_eq!(replacement.alias, vision.alias);
        assert_ne!(replacement.runner_id, vision.runner_id);
        assert_eq!(replacement.runner_generation, vision.runner_generation);
        let new_runner = layer.registry.runner_handle(&vision.alias).await.unwrap();
        let new_pid = new_runner.view().pid.unwrap();
        let stale_stop = layer.registry.stop_generation(&vision.alias, vision.runner_token()).await.unwrap();
        assert!(stale_stop.error.is_some() && new_runner.view().is_published());
        assert!(layer.registry.queue_handle(&vision.alias).await.unwrap().wall().is_none());
        let failure = engine::stop_instance_locked_inner(&app, None).await.unwrap_err();
        assert_eq!(failure.coded.code, Code::StopFailed);
        assert_eq!(host.adopted_run(), Some(replacement.clone()));
        assert_eq!(new_runner.token(), replacement.runner_token());
        let blocked = named().await.unwrap_err();
        assert_eq!(blocked.coded.code, Code::StopFailed);
        assert_eq!(host.adopted_run(), Some(replacement.clone()));
        assert_eq!(app.instance.lock().unwrap().pid, new_pid);
        assert!(layer.registry.get(&edited.alias).await.is_none());
        assert!(rv_accept_pid_alive(new_pid));
        assert!(plinth_engines::mtp::maintenance_lock(&path).is_err());
        tokio::time::sleep(Duration::from_secs(7)).await;
        crate::real::cmds::instances_stop_inner(&app, None, &vision.alias).await.unwrap();
        assert!(!rv_accept_pid_alive(new_pid));
        assert!(plinth_engines::mtp::maintenance_lock(&path).is_ok());

        // Recreate the identical entry between registration and start. Even the
        // created_at and numeric generation match. The old request must neither
        // publish nor clean up the newly registered entry.
        let gate = app.test_gate("workbench.registered");
        let swap = async {
            tokio::time::timeout(Duration::from_secs(20), gate.reached()).await.unwrap();
            let registry = &layer.registry;
            let entry = registry.get(&vision.alias).await.unwrap();
            let first = registry.runner_handle(&vision.alias).await.unwrap().token();
            registry.retire_workbench(&vision.alias, first).await;
            let next = registry.register_workbench(layer.lock.as_ref().unwrap(), entry.definition).await.unwrap();
            assert_ne!(next.runner_id, first.runner_id);
            assert_eq!(next.generation, first.generation);
            gate.open();
            next
        };
        let (refused, next) = tokio::join!(start(), swap);
        assert_eq!(refused.unwrap_err().coded.code, Code::InstanceInvalid);
        let untouched = layer.registry.runner_handle(&vision.alias).await.unwrap();
        assert_eq!(untouched.token(), next);
        assert!(untouched.view().pid.is_none());
        assert!(host.adopted_run().is_none());
        layer.registry.retire_workbench(&vision.alias, next).await;
        assert_eq!(presets(), before);
        assert_eq!(layer.store.aliases(), vec!["alpha", "beta", "default"]);
        assert_eq!(layer.registry.list().await.len(), 3);
        assert!(!lib.root().join("launch-identities").exists());
        eprintln!("stale approval refused, Auto/Off/File, profile edit, takeover, failed stop/retry, registration race, exact background stop and preset bytes verified");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn workbench_route_off_keeps_the_supervisor() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, layer, host, _, _) = desktop_start_rig(&t).await;
        assert!(!layer.routing);
        *app.ui.lock().unwrap() = json!({"notifications": false});
        *app.hw.lock().unwrap() = Some(Arc::new(plinth_runtime::HardwareProfile {
            cpu: None, memory: Some(plinth_runtime::hardware::MemoryInfo { total_bytes: 32 << 30, free_bytes: 16 << 30 }),
            gpus: vec![], cuda_driver_version: None, volumes: vec![], os: None,
            summary: Default::default(), notes: vec![], probe_ms: 0,
        }));
        let handle = exact_llama_handle(&app);
        projector_fake_llama_build(lib.root());
        let exe = lib.root().join("engines/llama_cpp/b12971-cpu").join(plinth_engines::llama_cpp::builds::server_exe_name());
        std::fs::copy(plinth_engines::contract::fake::helper_executable(), &exe).unwrap();
        let id = "local/work/imported/Model.gguf";
        let path = lib.root().join("models").join(id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, arch_gguf_bytes("llama", "Work")).unwrap();
        engine::start_instance_approved_checked(&app, &handle, "local/work", "Model.gguf",
            "llama_cpp", json!({"devices":"cpu","ctx":1024}), None, None, None, Some(id), None).await.unwrap();
        let pid = host.supervisor.status().await.unwrap().pid.unwrap();
        assert!(rv_accept_pid_alive(pid));
        assert!(host.adopted_run().is_none());
        assert_eq!(layer.registry.list().await.len(), 2);
        engine::stop_instance_locked_inner(&app, None).await.unwrap();
        assert!(!rv_accept_pid_alive(pid));
        assert!(!lib.root().join("launch-identities").exists());
    }
}
