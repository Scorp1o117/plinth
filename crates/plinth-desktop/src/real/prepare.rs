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

pub async fn plan(app: &Arc<App>, h: &AppHandle, mut req: PlanReq) -> Result<Value, String> {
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
                return plan_q4(app, h, &req, id, &hw, &root, file.to_string(), id.label().into(), Value::Null).await;
            }
        }
    }
    // An explicit library row selected for llama.cpp is a local row, not a Hub branch: resolve the exact row (and
    // refuse a deleted one) instead of planning Hub main or a matching import.
    let exact_row = req.library_id.as_deref().map(str::trim).is_some_and(|id| !id.is_empty());
    if exact_row && !req.repo.starts_with("local/") && req.revision.is_none() && req.engine.as_deref() == Some("llama_cpp") {
        return plan_exact_llama_cpp(app, &req, &root, &facts, &hw).await;
    }
    let (name, quant, files, verdict, revision, card, source_info) = if req.repo.starts_with("local/") {
        let card = super::library::local_card(app, &req.repo).await?;
        let f = card["files"][0].clone();
        let size = (f["size_gb"].as_f64().unwrap_or(0.0) * 1e9) as u64;
        (card["name"].as_str().unwrap_or("").to_string(), f["quant"].as_str().unwrap_or("").to_string(), vec![(f["name"].as_str().unwrap_or("").to_string(), size, None::<String>)], f["verdict"].clone(), "imported".to_string(), card, None)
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
            return plan_native_hub(app, &root, &hw, &facts, &rep, file, pack).await;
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
            let mut j = Box::pin(plan(app, h, PlanReq { repo: local.clone(), file: None, engine: req.engine.clone(), library_root: req.library_root.clone(), revision: None, smart_source_commit: None, source: None, library_id: None, download_projector: false })).await?;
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
    // The engine: the one asked for, else the card's recommended default ([`plinth_engines::recommend`]: the card class and the
    // model family decide, and llama.cpp is the last entry). A choice already made for this model is passed in by the screen and
    // wins here.
    let asked = req.engine.as_deref().filter(|e| !e.is_empty()).map(str::to_string);
    let engine = asked.or_else(|| {
        if req.revision.is_some() { None } else { card["engine_default"].as_str().map(str::to_string) }
    }).unwrap_or_else(|| "llama_cpp".to_string());
    if let Some(id) = qeng::engine_id(&engine).filter(|i| qeng::Q4.contains(i)) {
        let mut pj = plan_q4(app, h, &req, id, &hw, &root, name, quant, verdict).await?;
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
    let pj = json!({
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

async fn plan_native_hub(app: &Arc<App>, root: &Path, hw: &plinth_runtime::HardwareProfile, facts: &plinth_engines::HardwareFacts, rep: &plinth_hub::ProbeReport, file: &str, pack: native_hub::Pack<'_>) -> Result<Value, String> {
    // Native packs and engine builds stay Hugging Face/GitHub downloads: ModelScope is a model-file
    // source only. Refusing here beats downloading a pack whose companion set is not on ModelScope.
    if rep.source == RepoSource::ModelScope {
        return Err(errors::coded_string(&Coded::new(Code::HubInput).with(
            "detail",
            "native packs (.strata/.basalt) are downloaded from Hugging Face only; choose the same model on Hugging Face for its pack",
        )));
    }
    let id = pack.engine;
    if id == plinth_engines::EngineId::Strata {
        native_hub::inspect_strata(app, &rep.repo, &rep.revision, file).await?;
    }
    let free = free_bytes_for(hw, root);
    let (a, r, f) = (app.clone(), root.to_path_buf(), facts.clone());
    let install = tokio::task::spawn_blocking(move || qeng::native_install_estimate_blocking(&a, &r, id, &f, free)).await.map_err(|e| e.to_string())?.map_err(|e| e.plain())?;
    let engine_bytes = install["download_bytes"].as_u64().unwrap_or(0);
    let files: Vec<_> = pack.files.iter().map(|f| (f.path.clone(), f.size, f.sha256.clone())).collect();
    let space = space::plan(root, &rep.repo, &rep.revision, &files, Some(file), 0);
    let (fetch, reuse, free) = (space.fetch, space.reuse, space.volumes[0].free);
    let downloads: Vec<Value> = files.iter().zip(&space.hits).map(|((name, size, _), hit)| {
        json!({ "name": name, "size_gb": gb(*size), "reuse": hit })
    }).collect();
    let write = if id == plinth_engines::EngineId::Strata {
        plinth_engines::write_estimate::native_tokenizer_upper_bound(pack.files.iter().skip(2).map(|f| f.size).fold(0, u64::saturating_add))
    } else { 0 };
    let big = Big { download_bytes: fetch, write_bytes: 0, target: root.to_path_buf(), ledger_root: root.to_path_buf(), free_bytes: free };
    let start_big = Big { download_bytes: fetch.saturating_add(engine_bytes), write_bytes: write, ..big.clone() };
    let problems = |b: &Big| b.refused().into_iter().chain(space.problem()).map(|c| c.to_json()).collect::<Vec<_>>();
    let start_problems = problems(&start_big);
    let problems = problems(&big);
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
        "ok": problems.is_empty(), "problems": problems, "confirm": big.json(), "engine_install": {
            "needed": install["installed"] == false, "label": id.label(), "size_mb": engine_bytes / 1_000_000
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
    if qeng::is_q4(&plan.engine) && !native_download {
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
        if qeng::is_q4(&plan.engine) && !native_download {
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

async fn run(app: Arc<App>, h: AppHandle, task: String, mut plan: PlanRec, mode: String, ctl: Arc<TaskCtl>) {
    let name = plan.repo.rsplit('/').next().unwrap_or(&plan.repo).to_string();
    app.log(&h, "info", "prepare", format!("Preparing {} · {} · task {task}", plan.repo, plan.engine));
    let local = plan.repo.starts_with("local/");
    let native_download = !plan.json["native_download"].is_null();
    let exact_row_plan = !local && !plinth_hub::probe::is_commit(&plan.revision) && plan.json["source_exact_row"].as_bool() == Some(true);
    let exact_library_id = plan.json["library_id"].as_str().map(str::to_owned);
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
        let preset = super::settings::saved_preset(&app, &plan.repo, &file);
        match engine::start_instance_approved(&app, &h, &plan.repo, &file, "llama_cpp", preset, None, None, revision, library_id.as_deref()).await {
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
async fn plan_q4(app: &Arc<App>, h: &AppHandle, req: &PlanReq, id: plinth_engines::EngineId, hw: &Arc<plinth_runtime::HardwareProfile>, root: &Path, name: String, quant: String, verdict: Value) -> Result<Value, String> {
    let file = req.file.clone().unwrap_or_default();
    let listed_id = req.library_id.as_deref().map(str::trim).filter(|id| !id.is_empty()).map(str::to_string);
    let selection = if req.revision.is_none() {
        let (r2, repo2, file2, id2) = (root.to_path_buf(), req.repo.clone(), file.clone(), listed_id.clone());
        let allow_missing_last = id == plinth_engines::EngineId::Strata;
        tokio::task::spawn_blocking(move || match id2 {
            Some(id) if allow_missing_last => super::library::resolve_listed_model_file_allowing_missing_last(&r2, &repo2, None, &file2, &id, super::library::ShardCheck::CachedOrFresh),
            Some(id) => super::library::resolve_listed_model_file(&r2, &repo2, None, &file2, &id, super::library::ShardCheck::CachedOrFresh),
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
        let plan = qeng::plan_blocking_for_model(&a, &r, id, &mpath, ple_model_id.as_deref(), &f, free, &sink);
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
        "engine_install": q["engine_install"], "confirm": big_json, "q4": q,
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
    app.plans.lock().unwrap().insert(
        id_s.clone(),
        PlanRec { id: id_s, repo: req.repo.clone(), revision: local_revision, file_label: file_name, engine: id.as_str().into(), library_root: root.to_path_buf(), files: vec![], json: pj.clone() },
    );
    Ok(pj)
}

#[cfg(test)]
mod tests {
    use super::*;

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

}
