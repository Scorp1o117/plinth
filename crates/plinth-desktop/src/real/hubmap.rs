//! plinth-hub on the screen: probe reports, verdicts, model cards, search and the starter picks.
//! The JSON shapes are the ones `ui/js` reads (`ModelCard`, `Verdict`, `QuantFile`, `ProbeReport`). Wherever a sentence used
//! to be, there is now a code with parameters (`{ code, params }`) that the UI words in its language.

use super::{
    errors,
    hw::{engine_facts, hub_hardware},
    native_hub, qeng,
    state::{gb, gib, App},
};
use plinth_core::msg::{Code, Coded};
use plinth_engines::recommend::{self, EngineChoice, ModelShape};
use plinth_engines::{EngineId, HardwareFacts, Support, SupportLevel};
use plinth_hub::{
    catalog::{Catalog, CatalogEntry},
    compat::{LlamaCppBuild, ModelKind},
    discovery,
    estimate::{Estimator, Hardware, Offload},
    probe::{PlanSummary, RepoKind},
    HubError, ProbeOptions, ProbeReport, RepoSource,
};
use plinth_hub::registry::RepoApi;
use serde_json::{json, Value};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// The catalog that ships inside the app (committed snapshot of plinth-hub), usable offline.
pub const BUNDLED_CATALOG: &[u8] = include_bytes!("../../../plinth-hub/data/catalog.json");

pub fn load_catalog(data_dir: &std::path::Path) -> Catalog {
    // A catalog refreshed online (newer) wins over the bundled one.
    let bundled = Catalog::from_json(BUNDLED_CATALOG).expect("bundled catalog.json is valid");
    if let Ok(bytes) = std::fs::read(data_dir.join("catalog.json")) {
        if let Ok(c) = Catalog::from_json(&bytes) {
            if c.generated_unix >= bundled.generated_unix && !c.entries.is_empty() {
                return c;
            }
        }
    }
    bundled
}

struct HubLink {
    /// `None` for a bare `owner/name`: the settings' source order decides (Hugging Face first).
    source: Option<RepoSource>,
    repo: String,
    revision: String,
    file: Option<String>,
    directory: Option<String>,
}

fn parse_link(q: &str) -> Option<HubLink> {
    use percent_encoding::percent_decode_str;
    let address = plinth_hub::parse_repo_address(q).ok()?;
    let mut link = HubLink { source: address.source, repo: address.repo, revision: address.revision, file: None, directory: None };
    // A file or folder address keeps that target: `…/blob/main/sub/pack.strata` names a file,
    // `…/tree/main/sub` a folder. Both registries use the same three words in their page paths.
    let q = q.trim();
    let q = if !q.contains("://")
        && (q.starts_with("huggingface.co/")
            || q.starts_with("hf-mirror.com/")
            || q.starts_with("modelscope.cn/")
            || q.starts_with("www.modelscope.cn/"))
    {
        format!("https://{q}")
    } else {
        q.to_string()
    };
    if let Ok(url) = reqwest::Url::parse(&q) {
        let segments: Vec<String> = url.path_segments().map(|s| s.filter(|p| !p.is_empty()).map(str::to_string).collect()).unwrap_or_default();
        let repo_at = match link.source {
            Some(RepoSource::ModelScope) => segments.iter().position(|s| s == "models").map(|i| i + 1),
            _ => Some(0),
        };
        if let Some(at) = repo_at {
            if let Some(kind) = segments.get(at + 2).map(String::as_str).filter(|k| matches!(*k, "blob" | "resolve" | "tree")) {
                if let Some(rev) = segments.get(at + 3) {
                    let path = segments[at + 4..]
                        .iter()
                        .map(|s| percent_decode_str(s).decode_utf8().ok().map(|d| d.into_owned()))
                        .collect::<Option<Vec<_>>>()?;
                    let path: Vec<String> = path.into_iter().filter(|p| !p.contains(['/', '\\', ':']) && p != "." && p != "..").collect();
                    let joined = path.join("/");
                    if kind == "tree" {
                        if !joined.is_empty() { link.directory = Some(joined); }
                    } else if !joined.is_empty() {
                        link.file = Some(joined);
                    } else {
                        return None;
                    }
                    link.revision = rev.clone();
                }
            }
        }
        if link.file.is_none() && link.directory.is_none() {
            if let Some(file) = url.query_pairs().find_map(|(k, v)| (k.eq_ignore_ascii_case("filepath") && !v.is_empty()).then_some(v.into_owned())) {
                link.file = Some(file);
            }
        }
    }
    Some(link)
}

/// A repo-level query can use a local card when the Hub is unavailable. A file, folder or
/// non-default revision names a particular target and must keep that identity or return its error.
pub fn local_fallback_repo(q: &str) -> Option<String> {
    let link = parse_link(q)?;
    // A ModelScope address is never answered from the Hugging Face catalog: that would silently
    // change the registry the person named.
    (link.source != Some(RepoSource::ModelScope) && link.file.is_none() && link.directory.is_none() && link.revision == "main").then_some(link.repo)
}

/// The tier name (`tier.<name>` in the catalogs) and its VRAM in GB.
pub fn tier_label(vram_gb: f64) -> (&'static str, f64) {
    match vram_gb {
        v if v < 5.0 => ("entry", 4.0),
        v if v < 10.0 => ("mid", 8.0),
        v if v < 14.0 => ("good", 12.0),
        v if v < 20.0 => ("high", 16.0),
        _ => ("top", 24.0),
    }
}

/// The level names; the UI words them as `verdict.level.<name>`.
const LEVELS: [&str; 4] = ["smooth", "slow", "insufficient", "unsupported"];

/// Everything a verdict needs, whether it came from a live probe or from the catalog snapshot.
struct Judge<'a> {
    arch: &'a str,
    kind: ModelKind,
    plan: Option<PlanSummary>,
    verified: bool,
    total_layers: u32,
    hw: &'a Hardware,
    file_bytes: u64,
}

fn verdict(j: &Judge) -> Value {
    let build = LlamaCppBuild::pinned();
    let mk = |level: usize, reason: Coded| {
        let p = j.plan.as_ref();
        let mut v = json!({
            "level": LEVELS[level], "reason": reason,
            "vram_gb": p.map(|p| gib(p.vram_bytes)).unwrap_or(0.0), "ram_gb": p.map(|p| gib(p.ram_bytes)).unwrap_or(0.0),
            "disk_gb": gb(j.file_bytes), "ctx": p.map(|p| p.context).unwrap_or(0),
            "engine": if level == 3 { "" } else { "llama_cpp" },
            "engine_note": if level == 3 { Value::Null } else if j.verified { Coded::new(Code::VerdictEngineVerified).with("tag", build.tag.clone()).to_json() } else { Coded::new(Code::VerdictEngineEstimated).with("tag", build.tag.clone()).to_json() },
            "verified": j.verified, "estimate": !j.verified,
            "gpu_layers": Value::Null, "total_layers": j.total_layers, "cpu_moe": false,
        });
        if level == 1 && (p.is_none() || !build.supports(j.arch) || matches!(j.kind, ModelKind::Embedding)) {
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
    match j.kind {
        ModelKind::Chat => {}
        ModelKind::Embedding => return mk(1, Coded::new(Code::VerdictEmbedding)),
        ModelKind::Audio => return mk(3, Coded::new(Code::VerdictAudio)),
        ModelKind::Diffusion => return mk(3, Coded::new(Code::VerdictDiffusion)),
        ModelKind::DraftHead => return mk(3, Coded::new(Code::VerdictDraftHead)),
        ModelKind::Other if j.arch == "(unknown)" => {}
        ModelKind::Other => return mk(3, Coded::new(Code::VerdictOtherKind)),
    }
    if !build.supports(j.arch) {
        return mk(1, Coded::new(Code::VerdictArchUnsupported).with("arch", j.arch).with("tag", build.tag.clone()));
    }
    let Some(p) = j.plan.as_ref() else { return mk(1, Coded::new(Code::VerdictNoEstimate)) };
    if !p.fits {
        return mk(
            2,
            Coded::new(Code::VerdictNotFit).with("vram", p.vram_bytes).with("ram", p.ram_bytes).with("have_vram", j.hw.vram_bytes).with("have_ram", j.hw.ram_bytes),
        );
    }
    match p.offload {
        Offload::FullGpu => mk(0, Coded::new(Code::VerdictFullGpu)),
        Offload::CpuMoe { cpu_moe_layers, total_layers } => mk(1, Coded::new(Code::VerdictMoe).with("cpu_moe_layers", cpu_moe_layers).with("total_layers", total_layers)),
        Offload::GpuLayers { gpu_layers, total_layers } => mk(1, Coded::new(Code::VerdictPartial).with("gpu_layers", gpu_layers).with("total_layers", total_layers)),
        Offload::CpuOnly => mk(1, Coded::new(Code::VerdictCpuOnly)),
    }
}

fn rank(level: &str) -> u8 {
    match level {
        "smooth" => 0,
        "slow" => 1,
        "insufficient" => 2,
        _ => 3,
    }
}

fn card_name(repo: &str) -> String {
    let tail = repo.rsplit('/').next().unwrap_or(repo);
    tail.strip_suffix("-GGUF").or_else(|| tail.strip_suffix("-gguf")).unwrap_or(tail).to_string()
}

/// `task.<name>` in the catalogs.
fn task_label(pipeline: Option<&str>, multimodal: bool) -> &'static str {
    match (pipeline, multimodal) {
        (Some("image-text-to-text"), _) | (_, true) => "text_vision",
        _ => "text",
    }
}

/// The multimodal state a card shows (issue #73), from the same facts the launch uses: whether the model
/// understands images, whether its repository ships a projector (`repository_has_projector`, from the
/// repository's whole file list), and whether this model's files are on this PC already (`files_local`).
///
/// A card is not a plan: it is drawn from a probe or from the catalog snapshot, neither of which looks at
/// this PC's disk, so `files_local` is false and the state words the two remaining answers apart — the
/// repository ships a projector the download will bring (`vision_projector_available`) or the repository has
/// none (`vision_without_projector`). The prepare page refines the same state once its plan knows
/// which of these files are here.
///
/// A native pack file on a card is not read here, so its tower is [`PackVision::Unknown`]: a card never says a
/// pack can see because of its extension (issue #282). The library's own card reads the pack's own files.
fn multimodal_json(pipeline: Option<&str>, repository_has_projector: bool, files_local: bool, native_pack: bool) -> Value {
    if native_pack {
        let state = plinth_engines::vision::MultimodalState { understands_images: false, turned_off: false, projector_present: false, projector_fetchable: false, kind: plinth_engines::vision::VisionKind::NativePack, projector: None, pack_vision: Some(plinth_engines::vision::PackVision::Unknown) };
        return serde_json::to_value(&state).unwrap_or(Value::Null);
    }
    serde_json::to_value(&plinth_engines::vision::multimodal_state_declared(pipeline, repository_has_projector, files_local)).unwrap_or(Value::Null)
}

/// The name of the projector this repository ships: the first file of its first `mmproj` group,
/// from the repository's whole file list and never from the recommended variant (a projector belongs to no
/// quantisation). Empty when the repository has none, which is the only case that may warn about one.
fn projector_file(rep: &ProbeReport) -> String {
    rep.mmproj.first().and_then(|g| g.files.first()).map(|f| f.path.clone()).unwrap_or_default()
}

fn summary_line(params_b: f64, moe: bool, quant: &str, size_bytes: u64, level: &str) -> Value {
    Coded::new(Code::ModelSummary)
        .with("params", if params_b > 0.0 { format!("{:.1}B", params_b) } else { String::new() })
        .with("moe", moe)
        .with("quant", quant)
        .with("size", size_bytes)
        .with("level", level)
        .to_json()
}

/// The engines that can run a model with this architecture on this PC, best first ([`plinth_engines::recommend`]): the PC side comes
/// from the adapters' own `probe_support` (the card class, the driver, the package it has), the model side from the architecture the
/// header declared and from whether the file is a native pack. The card only shows the choices; the plan screen and the Studio use the
/// same order.
pub fn engine_order(app: &Arc<App>, root: &std::path::Path, facts: &HardwareFacts, shape: &ModelShape) -> Vec<EngineChoice> {
    let of = |id: EngineId| match id {
        // llama.cpp reads any GGUF; whether it knows the architecture is the verdict's business (it is only listed while it is not unsupported)
        EngineId::LlamaCpp => Support { level: SupportLevel::Recommended, reasons: Vec::new(), warnings: Vec::new() },
        _ => qeng::make(app, root, id)
            .map(|a| a.probe_support(facts))
            .unwrap_or_else(|_| Support { level: SupportLevel::Unsupported, reasons: Vec::new(), warnings: Vec::new() }),
    };
    recommend::engine_order(facts, shape, &of)
}

/// The three card fields the UI reads: `engines` (ids, best first), `engine_default` (the first entry, or `null`) and `engine_order`
/// (each entry with its reason and whether it is the fallback). `verdict.engine` keeps naming the engine the numbers are from.
pub(crate) fn engine_fields(order: &[EngineChoice]) -> Value {
    let entries: Vec<Value> = order
        .iter()
        .map(|c| json!({ "engine": c.engine.as_str(), "name": c.engine.label(), "tier": c.tier, "reason": c.reason, "fallback": c.fallback() }))
        .collect();
    json!({
        "engines": order.iter().map(|c| c.engine.as_str()).collect::<Vec<_>>(),
        "engine_default": order.first().map(|c| c.engine.as_str()),
        "engine_order": entries,
    })
}

fn card_err(c: Coded) -> String {
    errors::coded_string(&c)
}

/// A card from a live probe. The errors are codes for repositories that cannot be used.
pub fn card_from_probe(app: &Arc<App>, root: &std::path::Path, rep: &ProbeReport, hw: &Hardware, facts: &HardwareFacts) -> Result<Value, String> {
    let name = card_name(&rep.repo);
    match rep.kind {
        RepoKind::Gguf => {}
        RepoKind::Safetensors => {
            let alts: Vec<String> = rep.safetensors.as_ref().and_then(|s| s.quantized.as_ref()).map(|q| q.gguf.iter().take(4).map(|h| h.id.clone()).collect()).unwrap_or_default();
            return Err(card_err(if alts.is_empty() {
                Coded::new(Code::CardSafetensors).with("repo", rep.repo.clone())
            } else {
                Coded::new(Code::CardSafetensorsAlts).with("repo", rep.repo.clone()).with("alts", alts)
            }));
        }
        RepoKind::NativePacks => {},
        _ => return Err(card_err(Coded::new(Code::CardNoGguf).with("repo", rep.repo.clone()))),
    }
    let model = rep.model.as_ref();
    let params_b = model.map_or(0.0, |m| (m.parameters as f64 / 1e7).round() / 100.0);
    let mut files: Vec<Value> = Vec::new();
    let mut sizes = Vec::new();
    if let Some(m) = model { for v in rep.variants.iter().filter(|v| v.complete && !v.files.is_empty()) {
        let j = Judge { arch: &m.architecture, kind: m.kind, plan: v.plan.clone(), verified: !v.verified_engines.is_empty(), total_layers: m.layers as u32, hw, file_bytes: v.total_bytes };
        files.push(json!({
            "name": v.files[0].path,
            "quant": v.quant.clone().unwrap_or_else(|| v.id.clone()),
            "size_gb": gb(v.total_bytes),
            "split": v.shards.max(1),
            "recommended": false,
            "verdict": verdict(&j),
            "variant_id": v.id,
        }));
        sizes.push(v.total_bytes);
    } }
    for candidate in &rep.native_packs {
        let file = &candidate.file;
        // A tree entry whose name is not a native pack is skipped: a malformed card must not panic the UI.
        let Some(id) = native_hub::engine(&file.path) else { continue };
        let pack = native_hub::candidate(rep, file).and_then(|pack| {
            native_hub::support(app, root, facts, &file.path, id)?;
            Ok(pack)
        });
        let size = pack.as_ref().map_or(file.size, |p| p.files.iter().map(|f| f.size).sum());
        files.push(json!({
            "name": file.path, "native_engine": id.as_str(), "variant_id": file.path, "revision": rep.revision,
            "quant": id.label(), "size_gb": gb(size), "split": 1, "recommended": false,
            "verdict": native_hub::verdict(id, file, &pack),
        }));
        sizes.push(size);
    }
    if files.is_empty() {
        let code = if model.is_none() { Code::CardNoInfo } else { Code::CardIncomplete };
        return Err(card_err(Coded::new(code).with("repo", rep.repo.clone())));
    }
    let gguf = rep.recommended_variant.as_ref().and_then(|id| files.iter().position(|f| f["variant_id"] == id.as_str() && f["verdict"]["level"] != "unsupported"));
    let rec = gguf.unwrap_or_else(|| (0..files.len()).min_by_key(|&i| (rank(files[i]["verdict"]["level"].as_str().unwrap_or("")), sizes[i])).unwrap_or(0));
    files[rec]["recommended"] = json!(true);
    let verdict_v = files[rec]["verdict"].clone();
    let quant = files[rec]["quant"].as_str().unwrap_or("").to_string();
    let moe = model.and_then(|m| m.experts).unwrap_or(0) > 1;
    let verified = verdict_v["verified"] == true;
    // Best first, llama.cpp last ([`plinth_engines::recommend`]): the same order the prepare screen and the Studio use.
    let fields = if let Some(m) = model {
        engine_fields(&engine_order(app, root, facts, &ModelShape { architecture: Some(m.architecture.clone()), native_pack: false, basalt_pack: false }))
    } else {
        let engine = files[rec]["native_engine"].as_str().filter(|_| verdict_v["level"] != "unsupported");
        json!({ "engines": engine.into_iter().collect::<Vec<_>>(), "engine_default": engine, "engine_order": [] })
    };
    Ok(json!({
        "repo": rep.repo, "name": name, "author": rep.repo.split('/').next().unwrap_or(""),
        "params_b": params_b, "arch": model.map(|m| m.architecture.as_str()).unwrap_or(""),
        "task": task_label(rep.info.pipeline_tag.as_deref(), model.is_some_and(|m| m.multimodal_projector)),
        "multimodal": multimodal_json(rep.info.pipeline_tag.as_deref(), model.is_some_and(|m| m.multimodal_projector), false, files[rec]["native_engine"].as_str().is_some()),
        // The projector this repository ships (issue #73): the prepare plan carries it beside the weights when
        // the chosen files do not, so the fetch offer goes through the existing download path. Read from the
        // repository's whole file list (`rep.mmproj`, the `mmproj` groups of the probe), never from the
        // recommended variant only: a projector is not part of any quantisation.
        "projector_file": projector_file(rep),
        "projector_bytes": rep.mmproj.first().and_then(|g| g.files.first()).map(|f| f.size).unwrap_or(0),
        "projector_sha256": rep.mmproj.first().and_then(|g| g.files.first()).and_then(|f| f.sha256.clone()),
        "summary": summary_line(params_b, moe, &quant, sizes[rec], verdict_v["level"].as_str().unwrap_or("")),
        "downloads": rep.info.downloads.unwrap_or(0), "likes": rep.info.likes.unwrap_or(0),
        "verified": verified, "engines": fields["engines"].clone(), "engine_default": fields["engine_default"].clone(), "engine_order": fields["engine_order"].clone(),
        "files": files, "recommended": rec, "verdict": verdict_v, "moe": moe, "offline": false,
        "revision": rep.revision,
        // Which registry supplied this card's file list, sizes and hashes. The plan names it as the
        // identity authority when the person does not choose ModelScope explicitly.
        "source": rep.source.as_str(), "source_label": rep.source.label(),
    }))
}

/// A card from the catalog snapshot (no network). File names are variant ids; the exact file names come from a probe
/// when the model is picked.
pub fn card_from_entry(app: &Arc<App>, root: &std::path::Path, e: &CatalogEntry, hw: &Hardware, facts: &HardwareFacts, prefer_variant: Option<&str>) -> Value {
    let shape = e.shape.to_shape();
    let mut files: Vec<Value> = Vec::new();
    for v in &e.variants {
        let w = e.profile.to_profile(e.shape.n_layer, v.bytes);
        let rec = Estimator::new(&shape, &w, hw).recommend();
        let j = Judge { arch: &e.architecture, kind: e.kind, plan: Some(PlanSummary::from(&rec.plan)), verified: false, total_layers: e.shape.n_layer, hw, file_bytes: v.bytes };
        files.push(json!({
            "name": v.id, "quant": v.quant.clone().unwrap_or_else(|| v.id.clone()), "size_gb": gb(v.bytes), "split": v.shards.max(1),
            "recommended": false, "verdict": verdict(&j), "variant_id": v.id,
        }));
    }
    if files.is_empty() {
        files.push(json!({ "name": "", "quant": "?", "size_gb": 0.0, "split": 1, "recommended": false, "verdict": verdict(&Judge { arch: &e.architecture, kind: e.kind, plan: None, verified: false, total_layers: 0, hw, file_bytes: 0 }), "variant_id": "" }));
    }
    let mut best = prefer_variant.and_then(|id| e.variants.iter().position(|v| v.id == id));
    if best.is_none() {
        // Lowest rank first; among equals the quality sweet spot (4.5 to 6.6 bits per weight), highest first; else the smallest.
        let key = |i: usize| {
            let bpw = e.variants.get(i).and_then(|v| v.bpw).unwrap_or(0.0);
            let sweet = if (4.5..=6.6).contains(&bpw) { 0 } else { 1 };
            (rank(files[i]["verdict"]["level"].as_str().unwrap_or("")), sweet, -((bpw * 100.0) as i64) * (1 - sweet as i64), e.variants.get(i).map(|v| v.bytes).unwrap_or(0))
        };
        best = (0..files.len()).min_by_key(|i| key(*i));
    }
    let best = best.unwrap_or(0);
    files[best]["recommended"] = json!(true);
    let verdict_v = files[best]["verdict"].clone();
    let params_b = (e.parameters as f64 / 1e7).round() / 100.0;
    let moe = e.experts.unwrap_or(0) > 1;
    // Best first, llama.cpp last ([`plinth_engines::recommend`]), the same order the live probe gives a card.
    let fields = engine_fields(&engine_order(app, root, facts, &ModelShape { architecture: Some(e.architecture.clone()), native_pack: false, basalt_pack: false }));
    json!({
        "repo": e.repo, "name": card_name(&e.repo), "author": e.repo.split('/').next().unwrap_or(""),
        "params_b": params_b, "arch": e.architecture, "task": task_label(e.pipeline_tag.as_deref(), e.multimodal),
        "multimodal": multimodal_json(e.pipeline_tag.as_deref(), e.multimodal, false, false),
        // The repository's projector, when the catalog knows it ships one: the file's name and hash are only
        // known after a probe, which the prepare plan makes before it downloads anything.
        "projector_file": "", "projector_bytes": 0, "projector_sha256": Value::Null,
        "summary": summary_line(params_b, moe, files[best]["quant"].as_str().unwrap_or(""), e.variants.get(best).map(|v| v.bytes).unwrap_or(0), verdict_v["level"].as_str().unwrap_or("")),
        "downloads": e.downloads, "likes": e.likes, "verified": false,
        "engines": fields["engines"].clone(), "engine_default": fields["engine_default"].clone(), "engine_order": fields["engine_order"].clone(),
        "files": files, "recommended": best, "verdict": verdict_v, "moe": moe, "offline": true,
        "source": "huggingface", "source_label": "Hugging Face", "source_explicit": false,
    })
}

/// Probe a repository (cached for 15 minutes). The error is a code as JSON text for the UI.
pub async fn probe_cached(app: &Arc<App>, repo: &str) -> Result<(Arc<ProbeReport>, u64), String> {
    probe_cached_revision(app, repo, "main").await
}

pub async fn probe_cached_revision(app: &Arc<App>, repo: &str, revision: &str) -> Result<(Arc<ProbeReport>, u64), String> {
    probe_with_depth(app, repo, revision, plinth_hub::probe::ReadDepth::Full, None).await
}

/// Probe a named registry (`huggingface` / `modelscope`). Used by a search hit, which already knows
/// the registry it came from, and by an explicit ModelScope address.
pub async fn probe_cached_source(app: &Arc<App>, repo: &str, revision: &str, source: Option<RepoSource>) -> Result<(Arc<ProbeReport>, u64), String> {
    probe_with_depth(app, repo, revision, plinth_hub::probe::ReadDepth::Full, source).await
}

/// The quick read of a named registry (a plan with an explicit ModelScope address).
pub async fn probe_quick_source(app: &Arc<App>, repo: &str, revision: &str, source: Option<RepoSource>) -> Result<(Arc<ProbeReport>, u64), String> {
    probe_with_depth(app, repo, revision, plinth_hub::probe::ReadDepth::Quick, source).await
}

async fn probe_with_depth(app: &Arc<App>, repo: &str, revision: &str, depth: plinth_hub::probe::ReadDepth, source: Option<RepoSource>) -> Result<(Arc<ProbeReport>, u64), String> {
    let repo_key = repo.to_ascii_lowercase();
    let source_key = source.map(|s| s.as_str().to_string()).unwrap_or_else(|| "auto".into());
    let key = if revision == "main" && source.is_none() {
        format!("{repo_key}#{source_key}")
    } else {
        format!("{repo_key}@{revision}#{source_key}")
    };
    if let Some((at, rep, ms)) = app.probes.lock().unwrap().get(&key).cloned() {
        // A full report answers a quick ask as well; a quick one never answers a full ask.
        let have_full = rep.header.as_ref().map_or(true, |h| h.depth == plinth_hub::probe::ReadDepth::Full);
        if at.elapsed() < Duration::from_secs(900) && (depth == plinth_hub::probe::ReadDepth::Quick || have_full) {
            return Ok((rep, ms));
        }
    }
    let settings = app.settings();
    let order = settings.source_order;
    // The authority rule: an explicit address and `modelscope_only` choose ModelScope; everything
    // else asks Hugging Face first and only then falls back, with the reason recorded in the report.
    let first = match source {
        Some(s) => s,
        None if !order.allows_huggingface() => RepoSource::ModelScope,
        None => RepoSource::HuggingFace,
    };
    let hw = hub_hardware(&*app.hardware().await);
    let started = Instant::now();
    let mut opts = ProbeOptions::new(hw);
    opts.depth = depth;
    // The engine side owns the PLE table names; the hub only matches them to keep a companion table out of the model list.
    opts.ple_files = plinth_engines::qwen4::native_ple_files();
    let clients = |kind: RepoSource| -> Result<Arc<dyn RepoApi>, String> {
        match kind {
            RepoSource::HuggingFace => Ok(app.hub_client()?),
            RepoSource::ModelScope => Ok(app.ms_client()?),
        }
    };
    let rep = match plinth_hub::probe::probe_pinned_with(&clients(first)?, repo, revision, &opts).await {
        Ok(r) => r,
        Err(first_err) => {
            if source.is_none() && first == RepoSource::HuggingFace && order.needs_modelscope() {
                match plinth_hub::probe::probe_pinned_with(&clients(RepoSource::ModelScope)?, repo, revision, &opts).await {
                    Ok(mut r) => {
                        r.notes.push(format!(
                            "Hugging Face did not answer ({}); this report was made from ModelScope, and its file hashes are the identity the download will be checked against.",
                            first_err
                        ));
                        r
                    }
                    Err(ms_err) => {
                        return Err(errors::from_hub(&HubError::Unreachable {
                            what: format!("{repo}@{revision}"),
                            attempts: format!("Hugging Face: {first_err}; ModelScope: {ms_err}"),
                        }))
                    }
                }
            } else {
                return Err(errors::from_hub(&first_err));
            }
        }
    };
    let ms = started.elapsed().as_millis() as u64;
    let rep = Arc::new(rep);
    // Only a full report may answer a later full ask, so only it is cached.
    if depth == plinth_hub::probe::ReadDepth::Full {
        let mut cache = app.probes.lock().unwrap();
        let value = (Instant::now(), rep.clone(), ms);
        cache.insert(format!("{repo_key}@{}#{}", rep.revision, rep.source.as_str()), value.clone());
        cache.insert(key, value);
    }
    Ok((rep, ms))
}

/// The error string of a command is `{"code":..}`; true for "could not reach Hugging Face".
pub fn offline_error(e: &str) -> bool {
    e.contains("\"hub_unreachable\"")
}

/// Hits asked of each registry for one free-text search. More than the page shows, so a hit that
/// fails to probe can be replaced by the next match instead of leaving the page short (#294), and
/// "Load more" can continue through the ranked matches without asking the registry again. ModelScope
/// caps one search page at 50; fifty per registry is the per-search ceiling.
const SEARCH_HITS_PER_REGISTRY: usize = 50;
/// Cards one search page shows.
const SEARCH_CARDS: usize = 6;
/// How many recent searches keep their hit list for "Load more". Older cursors simply end.
const SEARCH_SESSIONS: usize = 8;

struct SearchState {
    hits: Vec<(discovery::ModelHit, RepoSource)>,
    next: usize,
    /// The first page returned the usable cards of a short page while a transient failure kept
    /// it retryable. The same cursor replays that page from the start; once it completes, the
    /// response replaces the partial page so recovered cards return to their ranked position.
    partial_first_page: bool,
}

/// One free-text search's ordered, deduplicated hits. The cursor is opaque to the UI; each page
/// starts where the previous page stopped, and the session is shared by its cursor until it falls
/// out of the recent-search ring.
pub struct SearchSession {
    cursor: String,
    state: tokio::sync::Mutex<SearchState>,
}

struct ProbedPage {
    cards: Vec<Value>,
    next: usize,
    total: usize,
    last_err: Option<String>,
    transient_err: Option<String>,
    retryable: bool,
    replace: bool,
}

fn search_page_json(cards: Vec<Value>, next: Option<String>) -> Value {
    json!({ "cards": cards, "next": next, "has_more": next.is_some() })
}

fn search_page_replace_json(cards: Vec<Value>, next: Option<String>) -> Value {
    json!({ "cards": cards, "next": next, "has_more": next.is_some(), "replace": true })
}

/// A probe failed because the registry could not be reached or answered badly, not because the
/// repository has no usable model. Such hits stay at the head of the next page so "Load more" can
/// be retried after the network returns instead of treating the outage as the end of the list.
fn transient_probe_error(err: &str) -> bool {
    let code = serde_json::from_str::<Value>(err).ok().and_then(|v| v.get("code").and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
    matches!(code.as_str(), "hub_unreachable" | "hub_http" | "hub_bad_response" | "hub_io")
}

/// Probe one further page of `session`'s hits. The session lock is held across probing so two calls
/// for the same cursor cannot deliver the same hit twice; a new query uses a new session and never
/// waits on this one. One 40-second deadline bounds each page; failed probes are refilled from the
/// following hits by `discovery::probe_page_errors`, preserving hit order (#294).
async fn probe_session_page(app: &Arc<App>, session: &Arc<SearchSession>, root: &std::path::Path, hw: &Hardware, facts: &HardwareFacts, target: usize) -> ProbedPage {
    let mut state = session.state.lock().await;
    let start = state.next;
    let total = state.hits.len();
    if start >= total || target == 0 {
        return ProbedPage { cards: vec![], next: start.min(total), total, last_err: None, transient_err: None, retryable: false, replace: false };
    }
    let was_partial_first_page = state.partial_first_page;
    let remaining: Vec<(String, RepoSource)> = state.hits[start..].iter().map(|(h, source)| (h.id.clone(), *source)).collect();
    let remaining_len = remaining.len();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(40);
    let (app, root, hw, facts) = (app.clone(), root.to_path_buf(), hw.clone(), facts.clone());
    let probe = move |j: usize| {
        let (app, repo, source) = (app.clone(), remaining[j].0.clone(), remaining[j].1);
        let (root, hw, facts) = (root.clone(), hw.clone(), facts.clone());
        async move {
            let (rep, _) = probe_cached_source(&app, &repo, "main", Some(source)).await?;
            card_from_probe(&app, &root, &rep, &hw, &facts)
        }
    };
    let (got, next_rel, errors) = discovery::probe_page_errors(remaining_len, 0, target, deadline, probe).await;
    // Record transient failures separately from the last error: a permanent failure finishing
    // later must not hide an earlier outage. Any transient failure is retryable, even when later
    // hits fill the page: otherwise that matching repository is consumed without ever being shown.
    // Keep `next` at the page's start and return that transient error; the same cursor probes these
    // hits again once the connection is back. Permanent-only failures are refilled and consumed as
    // before (#294).
    let last_err = errors.last().map(|(_, e)| e.clone());
    let transient_err = errors.iter().find_map(|(_, e)| transient_probe_error(e).then(|| e.clone()));
    let retryable = transient_err.is_some();
    state.next = if retryable { start } else { start + next_rel };
    let replace = was_partial_first_page && !retryable;
    if !retryable {
        state.partial_first_page = false;
    }
    ProbedPage { cards: got.into_iter().map(|(_, card)| card).collect(), next: state.next, total, last_err, transient_err, retryable, replace }
}

/// Continue a free-text search from an opaque cursor. An unknown or expired cursor ends quietly
/// (no cards, no next), so a stale request can never show cards from another query.
async fn search_more(app: &Arc<App>, cursor: &str) -> Result<Value, String> {
    let session = app.searches.lock().unwrap().iter().find(|s| s.cursor == cursor).cloned();
    let Some(session) = session else {
        return Ok(search_page_json(vec![], None));
    };
    let prof = app.hardware().await;
    let hw = hub_hardware(&prof);
    let facts = engine_facts(&prof);
    let root = app.library_root().await;
    let page = probe_session_page(app, &session, &root, &hw, &facts, SEARCH_CARDS).await;
    if page.retryable {
        if let Some(err) = page.transient_err {
            return Err(err);
        }
    }
    let next = (page.next < page.total).then(|| cursor.to_string());
    if page.replace {
        Ok(search_page_replace_json(page.cards, next))
    } else {
        Ok(search_page_json(page.cards, next))
    }
}

pub async fn search(app: &Arc<App>, query: &str, sort: &str) -> Result<Vec<Value>, String> {
    let page = search_page(app, query, sort, None).await?;
    Ok(page["cards"].as_array().cloned().unwrap_or_default())
}

pub async fn search_page(app: &Arc<App>, query: &str, sort: &str, cursor: Option<&str>) -> Result<Value, String> {
    if let Some(cursor) = cursor.map(str::trim).filter(|c| !c.is_empty()) {
        return search_more(app, cursor).await;
    }
    let prof = app.hardware().await;
    let hw = hub_hardware(&prof);
    let facts = engine_facts(&prof);
    let root = app.library_root().await;
    let cat = app.catalog.lock().unwrap().clone();
    let q = query.trim();
    if q.is_empty() {
        let ids = if sort == "downloads" { &cat.top_downloads } else { &cat.trending };
        let mut out: Vec<Value> = ids.iter().filter_map(|id| cat.entries.iter().find(|e| &e.repo == id)).map(|e| card_from_entry(app, &root, e, &hw, &facts, None)).collect();
        if out.is_empty() {
            out = cat.entries.iter().map(|e| card_from_entry(app, &root, e, &hw, &facts, None)).collect();
        }
        out.truncate(24);
        return Ok(search_page_json(out, None));
    }
    // A folder of this PC (`local/<folder>`, the id the import returns) is read from the library before anything is parsed as a Hub
    // id: the folder part is a real folder name, so it may hold a space ("Qwen3 8B"), which `parse_repo` refuses as a Hub id.
    if let Some(repo) = super::library::local_repo(q) {
        return Ok(search_page_json(vec![super::library::local_card(app, &repo).await?], None));
    }
    if let Some(link) = parse_link(q) {
        let (rep, _) = probe_cached_source(app, &link.repo, &link.revision, link.source).await?;
        let mut card = card_from_probe(app, &root, &rep, &hw, &facts)?;
        card["source_explicit"] = json!(link.source.is_some());
        let explicit = link.file.is_some() || link.directory.is_some() || link.revision != "main";
        let files = card["files"].as_array().expect("model card files");
        let picked = if let Some(file) = link.file {
            let variant = rep.variants.iter().find(|v| v.files.iter().any(|f| f.path == file));
            Some(files.iter().position(|f| f["name"] == file || variant.is_some_and(|v| f["variant_id"] == v.id.as_str()))
                .ok_or_else(|| card_err(Coded::new(Code::FileNotFound).with("file", file)))?)
        } else if let Some(dir) = link.directory {
            let prefix = format!("{dir}/");
            Some(files.iter().enumerate().filter(|(_, f)| f["name"].as_str().is_some_and(|name| name.starts_with(&prefix)))
                .min_by_key(|(_, f)| (rank(f["verdict"]["level"].as_str().unwrap_or("")), f["recommended"] != true))
                .map(|(i, _)| i).ok_or_else(|| card_err(Coded::new(Code::FileNotFound).with("file", dir)))?)
        } else { None };
        if let Some(picked) = picked {
            card["selected_file"] = card["files"][picked]["name"].clone();
            card["verdict"] = card["files"][picked]["verdict"].clone();
        }
        if explicit {
            let files = card["files"].as_array_mut().expect("model card files");
            for file in files.iter_mut().filter(|f| f["native_engine"].is_null()) {
                file["revision"] = json!(rep.revision);
            }
        }
        return Ok(search_page_json(vec![card], None));
    }
    // Free text: ask each registry the settings allow for GGUF repositories, in source order, then
    // probe the best few in parallel. The two searches return the same hit shape, so a repository
    // found in both is listed once, under the registry the order prefers.
    let order = app.settings().source_order;
    let mut listed: Vec<(discovery::ModelHit, RepoSource)> = vec![];
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut hf_err: Option<String> = None;
    // Search is discovery, not a download: both registries are searched whatever the download
    // order says (except `modelscope_only`, where the person asked not to see Hugging Face). A
    // result carries its registry, and picking it makes that registry the plan's explicit address.
    let kinds: Vec<RepoSource> = if !order.allows_huggingface() {
        vec![RepoSource::ModelScope]
    } else if order.kinds().first() == Some(&plinth_runtime::download::DownloadSourceKind::ModelScope) {
        vec![RepoSource::ModelScope, RepoSource::HuggingFace]
    } else {
        vec![RepoSource::HuggingFace, RepoSource::ModelScope]
    };
    for kind in kinds {
        let hits = match kind {
            RepoSource::HuggingFace => match app.hub_client() {
                Ok(c) => discovery::search_gguf(&c, q, SEARCH_HITS_PER_REGISTRY).await.map_err(|e| errors::from_hub(&e)),
                Err(e) => Err(e),
            },
            RepoSource::ModelScope => match app.ms_client() {
                Ok(c) => c.search(q, SEARCH_HITS_PER_REGISTRY).await.map_err(|e| errors::from_hub(&e)),
                Err(e) => Err(e),
            },
        };
        match hits {
            Ok(hs) => {
                for h in hs {
                    // Repository ids are case-insensitive on both registries; one card per repository
                    // across both sources and across every page.
                    if seen.insert(h.id.to_ascii_lowercase()) {
                        listed.push((h, kind));
                    }
                }
            }
            Err(e) => {
                if kind == RepoSource::HuggingFace {
                    hf_err = Some(e);
                }
            }
        }
    }
    if listed.is_empty() {
        if let Some(msg) = hf_err {
            if offline_error(&msg) {
                let low = q.to_lowercase();
                let hits: Vec<Value> = cat.entries.iter().filter(|e| e.repo.to_lowercase().contains(&low)).map(|e| card_from_entry(app, &root, e, &hw, &facts, None)).collect();
                if !hits.is_empty() {
                    return Ok(search_page_json(hits, None));
                }
            }
            return Err(msg);
        }
        return Err(errors::from_hub(&HubError::NotFound { what: q.into() }));
    }
    // Probe the first page until it is full, refilling each failed slot from the next hit and keeping
    // the rest of the ordered list for later pages (#294).
    let cursor = format!("search-{}", app.seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1);
    let session = Arc::new(SearchSession {
        cursor: cursor.clone(),
        state: tokio::sync::Mutex::new(SearchState { hits: listed, next: 0, partial_first_page: false }),
    });
    {
        let mut recent = app.searches.lock().unwrap();
        recent.push_front(session.clone());
        while recent.len() > SEARCH_SESSIONS {
            recent.pop_back();
        }
    }
    let page = probe_session_page(app, &session, &root, &hw, &facts, SEARCH_CARDS).await;
    if page.cards.is_empty() {
        let last_err = page.transient_err.or(page.last_err).unwrap_or_default();
        return Err(if last_err.is_empty() { errors::from_hub(&HubError::NotFound { what: q.into() }) } else { last_err });
    }
    // A short first page with usable cards is shown now, not turned into an error. Keep the same
    // cursor for an explicit retry: while it stays short the retry reports the transient error,
    // and the completed retry replaces the partial page in ranked order.
    if page.retryable {
        session.state.lock().await.partial_first_page = true;
    }
    let next = (page.next < page.total).then_some(cursor);
    Ok(search_page_json(page.cards, next))
}

pub async fn probe_json(app: &Arc<App>, repo: &str, revision: Option<&str>, source: Option<&str>) -> Result<Value, String> {
    if repo.starts_with("local/") {
        // The revision the caller named is the one that answers; a pinned commit that is not here is never answered from `main`.
        return super::library::library_probe(app, repo, revision, None).await;
    }
    let source = source.and_then(RepoSource::parse);
    let (rep, ms) = probe_cached_source(app, repo, revision.unwrap_or("main"), source).await?;
    let m = rep.model.as_ref();
    let arch = m.map(|m| m.architecture.clone()).unwrap_or_default();
    let build = LlamaCppBuild::pinned();
    let files: Vec<Value> = rep
        .variants
        .iter()
        .flat_map(|v| v.files.iter())
        .chain(rep.native_packs.iter().map(|p| &p.file))
        .map(|f| json!({ "name": f.path, "size_bytes": f.size, "lfs_sha256_prefix": f.sha256.as_deref().map(|h| h.chars().take(16).collect::<String>()).unwrap_or_default() }))
        .collect();
    Ok(json!({
        "repo": rep.repo, "revision": rep.revision, "source": rep.source.as_str(), "endpoint": rep.endpoint, "took_ms": ms,
        "files": files, "arch": arch,
        "layers": m.map(|m| m.layers).unwrap_or(0), "kv_heads": m.and_then(|m| m.kv_heads).unwrap_or(0), "head_dim": m.and_then(|m| m.head_dim).unwrap_or(0),
        // What the Hub could read, and from what: a GGUF header, a `config.json` (`text_config.max_position_embeddings`
        // included), or nothing — a repository of native packs has no header to read, so its length stays unknown
        // instead of being answered with a number (issue #279).
        "ctx_train": m.and_then(|m| m.context_length).unwrap_or(0),
        "ctx_source": match rep.kind {
            RepoKind::Gguf => "gguf_header",
            RepoKind::Safetensors => "hub_config",
            _ => "unknown",
        },
        "ctx_rope_scaling": m.and_then(|m| {
            let r = &m.rope;
            let active = r.scaling_type.as_deref().is_some_and(|t| t != "none") || r.scaling_factor.is_some_and(|f| f > 1.0);
            active.then(|| json!({ "kind": r.scaling_type, "factor": r.scaling_factor, "original_context": r.original_context }))
        }),
        "experts": m.and_then(|m| match (m.experts, m.experts_used) { (Some(a), Some(b)) if a > 1 => Some(json!([a, b])), _ => None }),
        "chat_template": m.and_then(|m| m.has_chat_template).unwrap_or(false),
        "header_bytes_read": rep.usage.bytes_read, "weights_downloaded_bytes": 0,
        "supported": build.supports(&arch), "support_source": Coded::new(Code::ProbeSupportSource).with("tag", build.tag.clone()).with("count", build.architecture_count()),
    }))
}

/// Starter picks for a VRAM tier, from the catalog snapshot.
pub async fn starters(app: &Arc<App>, vram_override: Option<f64>) -> Value {
    let prof = app.hardware().await;
    let mut hw = hub_hardware(&prof);
    let facts = engine_facts(&prof);
    let root = app.library_root().await;
    let detected = hw.vram_bytes as f64 / 1073741824.0;
    let vram = vram_override.unwrap_or(detected);
    if vram_override.is_some() {
        hw.vram_bytes = (vram * 1073741824.0) as u64;
        if hw.ram_bytes < 16 * 1073741824 {
            hw.ram_bytes = 16 * 1073741824;
        }
    }
    let (label, tier) = tier_label(vram);
    let cat = app.catalog.lock().unwrap().clone();
    let mut picks = cat.starters(&hw, 6);
    picks.sort_by_key(|p| p.parameters);
    // `starter.role.<name>` in the catalogs.
    let roles = |i: usize, n: usize| -> &'static str {
        if i == 0 {
            "try"
        } else if i + 1 == n {
            "strongest"
        } else {
            "daily"
        }
    };
    // Keep at most three: the quickest, one in the middle, the strongest.
    let chosen: Vec<_> = match picks.len() {
        0..=3 => picks.clone(),
        n => vec![picks[0].clone(), picks[n / 2].clone(), picks[n - 1].clone()],
    };
    let n = chosen.len();
    let out: Vec<Value> = chosen
        .iter()
        .enumerate()
        .filter_map(|(i, p)| cat.entries.iter().find(|e| e.repo == p.repo).map(|e| json!({ "role": roles(i, n), "card": card_from_entry(app, &root, e, &hw, &facts, Some(&p.variant)) })))
        .collect();
    json!({ "tier": label, "tier_vram_gb": tier, "detected_vram_gb": (detected * 10.0).round() / 10.0, "picks": out, "catalog_date": cat.generated_date })
}

/// Verdict of one file of a repository.
pub async fn compat(app: &Arc<App>, repo: &str, file: Option<&str>) -> Result<Value, String> {
    let hw = hub_hardware(&*app.hardware().await);
    let cards = search(app, repo, "").await?;
    let c = cards.into_iter().next().ok_or_else(|| errors::from_hub(&HubError::NotFound { what: repo.into() }))?;
    let files = c["files"].as_array().cloned().unwrap_or_default();
    let exact = file.and_then(|n| files.iter().find(|f| f["name"] == n || f["variant_id"] == n));
    let f = if file.is_some_and(|n| native_hub::engine(n).is_some()) { exact } else { exact.or_else(|| files.get(c["recommended"].as_u64().unwrap_or(0) as usize)) };
    let _ = hw;
    f.map(|f| f["verdict"].clone()).ok_or_else(|| errors::coded_string(&Coded::new(Code::FileNotFound).with("file", file.unwrap_or(""))))
}

/// Refresh the catalog snapshot from the Hub (top 30 by trending and downloads; takes a few minutes on a slow link).
pub async fn refresh_catalog(app: &Arc<App>) -> Result<(String, usize), String> {
    let client = app.hub_client()?;
    let opts = plinth_hub::catalog::CatalogOptions { top: 30, max_bytes: plinth_hub::catalog::DEFAULT_MAX_BYTES, concurrency: 8, kv: plinth_hub::KvType::F16, depth: plinth_hub::probe::ReadDepth::Quick, ple_files: plinth_engines::qwen4::native_ple_files() };
    let cat = tokio::time::timeout(Duration::from_secs(420), plinth_hub::catalog::generate(&client, &opts))
        .await
        .map_err(|_| errors::coded_string(&Coded::new(Code::CatalogTimeout)))?
        .map_err(|e| errors::from_hub(&e))?;
    if cat.entries.is_empty() {
        return Err(errors::coded_string(&Coded::new(Code::CatalogEmpty)));
    }
    let dir = app.store.path().parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let _ = std::fs::create_dir_all(&dir);
    let json = serde_json::to_vec(&cat).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("catalog.json"), json).map_err(|e| errors::coded_string(&Coded::new(Code::CatalogSaveFailed).with("detail", e.to_string())))?;
    let (date, n) = (cat.generated_date.clone(), cat.entries.len());
    *app.catalog.lock().unwrap() = Arc::new(cat);
    Ok((date, n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_catalog_data_does_not_block_selection() {
        let hw = Hardware::new(16.0, 32.0);
        let check = |arch: &str, kind| verdict(&Judge { arch, kind, plan: None, verified: false, total_layers: 0, hw: &hw, file_bytes: 1 });
        for v in [check("future", ModelKind::Chat), check("llama", ModelKind::Chat), check("bert", ModelKind::Embedding)] {
            assert_eq!(v["level"], "slow");
            assert_eq!(v["level_label"], "unverified");
            assert_eq!(v["engine"], "llama_cpp");
        }
        assert_eq!(check("future", ModelKind::DraftHead)["level"], "unsupported");
    }

    #[test]
    fn repo_ids_and_links_are_recognised() {
        assert_eq!(local_fallback_repo("Qwen/Qwen2.5-0.5B-Instruct-GGUF").as_deref(), Some("Qwen/Qwen2.5-0.5B-Instruct-GGUF"));
        assert_eq!(local_fallback_repo("https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct-GGUF/tree/main").as_deref(), Some("Qwen/Qwen2.5-0.5B-Instruct-GGUF"));
        assert_eq!(local_fallback_repo("qwen small model"), None);
        assert_eq!(local_fallback_repo("https://huggingface.co/a/b/blob/main/sub/pack.strata"), None);
        assert_eq!(local_fallback_repo("https://huggingface.co/a/b/tree/main/sub"), None);
        assert_eq!(local_fallback_repo("https://huggingface.co/a/b/tree/v1"), None);
    }

    #[test]
    fn modelscope_addresses_are_parsed_and_never_replaced_by_the_hf_catalog() {
        let link = parse_link("https://modelscope.cn/models/Qwen/Qwen2.5-0.5B-Instruct-GGUF").unwrap();
        assert_eq!(link.source, Some(RepoSource::ModelScope));
        assert_eq!(link.repo, "Qwen/Qwen2.5-0.5B-Instruct-GGUF");
        let link = parse_link("modelscope:Qwen/Qwen2.5-0.5B-Instruct-GGUF").unwrap();
        assert_eq!(link.source, Some(RepoSource::ModelScope));
        assert_eq!(parse_link("modelrepo:Qwen/Qwen2.5-0.5B-Instruct-GGUF").unwrap().source, Some(RepoSource::ModelScope));
        // An explicit ModelScope repo is never answered from the Hugging Face catalog, even when a
        // repository of the same name exists there.
        assert_eq!(local_fallback_repo("https://modelscope.cn/models/Qwen/Qwen2.5-0.5B-Instruct-GGUF"), None);
        assert_eq!(local_fallback_repo("Qwen/Qwen2.5-0.5B-Instruct-GGUF").as_deref(), Some("Qwen/Qwen2.5-0.5B-Instruct-GGUF"));
        // A bare id names no registry; the settings decide.
        assert_eq!(parse_link("Qwen/Qwen2.5-0.5B-Instruct-GGUF").unwrap().source, None);
    }

    #[test]
    fn a_local_folder_name_with_a_space_stays_local() {
        // The id the import returns is `local/<folder>`, and a folder name may hold a space: it is read as this PC's model, before
        // any Hub parsing, so it never reaches the Hub (issue #39).
        assert_eq!(super::super::library::local_repo("local/Qwen3 8B").as_deref(), Some("local/Qwen3 8B"));
        assert_eq!(super::super::library::local_repo("  local/Qwen3 8B/ ").as_deref(), Some("local/Qwen3 8B"));
        assert_eq!(local_fallback_repo("local/Qwen3 8B"), None, "a Hub id holds no space, which is why the local route has to come first");
        // a query that names only this PC is not a Hub id, and a Hub id is not one of this PC's models
        assert_eq!(super::super::library::local_repo("Qwen/Qwen3-8B-GGUF"), None);
        assert_eq!(super::super::library::local_repo("qwen small model"), None);
        assert_eq!(super::super::library::local_repo("local/"), None);
        // Hub ids and links still parse as they did
        assert_eq!(local_fallback_repo("Qwen/Qwen3-8B-GGUF").as_deref(), Some("Qwen/Qwen3-8B-GGUF"));
        assert_eq!(local_fallback_repo("https://huggingface.co/Qwen/Qwen3-8B-GGUF/tree/main").as_deref(), Some("Qwen/Qwen3-8B-GGUF"));
    }

    #[test]
    fn the_bundled_catalog_parses_and_has_entries() {
        let cat = plinth_hub::catalog::Catalog::from_json(BUNDLED_CATALOG).expect("bundled catalog.json");
        assert!(!cat.entries.is_empty());
    }

    /// The card's three answers about a projector. `projector_present` is about this PC's files,
    /// and a card never has them, so the two cases a repository can be in must not read the same: a repository
    /// that ships `mmproj-*.gguf` is `vision_projector_available` (the download brings it); only a repository
    /// without one is `vision_without_projector`.
    #[test]
    fn a_card_words_a_projector_the_repository_ships_apart_from_one_it_does_not() {
        use plinth_engines::vision::multimodal_state_declared;
        // unsloth/Qwen3.8-27B-GGUF, unsloth/gemma-4-26B-A4B-it-GGUF and davidondrej/Qwen4-35B-A3B-Cloudroom-GGUF:
        // the catalog (and the probe) says the repository ships a projector, and its files are not here yet.
        for pipeline in [Some("image-text-to-text"), None] {
            let state = multimodal_json(pipeline, true, false, false);
            assert_eq!(state["understands_images"], json!(true), "{state}");
            assert_eq!(state["projector_present"], json!(false), "{state}");
            assert_eq!(state["projector_fetchable"], json!(true), "{state}");
            assert_eq!(multimodal_state_declared(pipeline, true, false).label(), "vision_projector_available");
        }
        // a repository with no projector at all is the only case that may warn
        let none = multimodal_json(Some("image-text-to-text"), false, false, false);
        assert_eq!(none["projector_fetchable"], json!(false), "{none}");
        assert_eq!(multimodal_state_declared(Some("image-text-to-text"), false, false).label(), "vision_without_projector");
        // a native pack on a card is not read here, so it says nothing about pictures rather than claiming them
        let pack = multimodal_json(None, false, false, true);
        assert_eq!(pack["kind"], json!("native_pack"), "{pack}");
        assert_eq!(pack["projector_fetchable"], json!(false), "{pack}");
        assert_eq!(pack["pack_vision"], json!("unknown"), "{pack}");
        assert_eq!(pack["understands_images"], json!(false), "{pack}");
    }
    fn search_fixture_app(dir: &std::path::Path, url: &str) -> Arc<App> {
        let app = Arc::new(App::for_test(dir));
        {
            let mut settings = app.settings.lock().unwrap();
            settings.endpoints = vec![url.into()];
            settings.modelscope_endpoints = vec![url.into()];
            settings.active_library = Some(dir.to_path_buf());
        }
        let profile: plinth_runtime::HardwareProfile = serde_json::from_value(json!({
            "gpus": [{"name":"RTX 5070 Ti fixture","vendor":"nvidia","integrated":false,"vram_total_mib":16384,
                "driver_version":"621.47","compute_capability":"12.0","source":"nvidia_smi"}],
            "volumes":[], "notes":[], "probe_ms":0, "summary":{"gpu_class":"high_end","tips":[],"storage":[]}
        })).unwrap();
        *app.hw.lock().unwrap() = Some(Arc::new(profile));
        app
    }

    /// A tiny loopback registry that serves both a Hugging Face and a ModelScope search plus
    /// the metadata and the small GGUF header each probe reads. No weights are served and no
    /// model is downloaded.
    async fn search_fixture_server(gguf: Vec<u8>, bad: &'static [&'static str]) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        let sha = plinth_core::hash::sha256_bytes(&gguf);
        let rev = "0123456789abcdef0123456789abcdef01234567";
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let gguf = Arc::new(gguf);
        let outage = Arc::new(AtomicUsize::new(0));
        let outage_server = outage.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let gguf = gguf.clone();
                let sha = sha.clone();
                let outage = outage_server.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut chunk = [0u8; 4096];
                    while !request.ends_with(b"\r\n\r\n") {
                        let Ok(n) = socket.read(&mut chunk).await else { return };
                        if n == 0 { return; }
                        request.extend_from_slice(&chunk[..n]);
                    }
                    let text = String::from_utf8_lossy(&request).to_string();
                    let target = text.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
                    let (path, query) = target.split_once('?').unwrap_or((target, ""));
                    let is_search = (path == "/api/models" && query.contains("filter=gguf"))
                        || (path == "/openapi/v1/models" && query.contains("filter.library=gguf"));
                    let outage_mode = outage.load(Ordering::SeqCst);
                    if outage_mode != 0 && !is_search && !(outage_mode == 2 && path.contains("/hf/g8")) {
                        let body = b"{\"error\":\"outage\"}";
                        let header = format!("HTTP/1.1 503 Service Unavailable\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        let _ = socket.write_all(header.as_bytes()).await;
                        let _ = socket.write_all(body).await;
                        return;
                    }
                    let range = text.lines().find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        if !k.eq_ignore_ascii_case("range") { return None; }
                        let spec = v.trim().strip_prefix("bytes=")?;
                        let (a, b) = spec.split_once('-')?;
                        Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?))
                    });
                    let hf_hits: Vec<serde_json::Value> = (0..16).map(|i| json!({"id": format!("hf/g{i}"), "downloads": 1000 - i, "tags": ["gguf"]})).chain(std::iter::once(json!({"id": "shared/both", "downloads": 5, "tags": ["gguf"]}))).collect();
                    let ms_hits: Vec<serde_json::Value> = vec![
                        json!({"id": "HF/G0", "downloads": 999, "likes": 1, "tags": ["library:gguf"]}),
                        json!({"id": "shared/both", "downloads": 500, "likes": 1, "tags": ["library:gguf"]}),
                        json!({"id": "ms/m0", "downloads": 400, "likes": 1, "tags": ["library:gguf"]}),
                        json!({"id": "ms/m1", "downloads": 300, "likes": 1, "tags": ["library:gguf"]}),
                        json!({"id": "ms/m2", "downloads": 200, "likes": 1, "tags": ["library:gguf"]}),
                        json!({"id": "ms/m3", "downloads": 100, "likes": 1, "tags": ["library:gguf"]}),
                        json!({"id": "ms/m4", "downloads": 50, "likes": 1, "tags": ["library:gguf"]}),
                    ];
                    let mut status = "200 OK";
                    let mut extra_header = String::new();
                    let valid = |repo: &str| !bad.iter().any(|b| b.eq_ignore_ascii_case(repo));
                    let body: Vec<u8> = if path == "/api/models" && query.contains("filter=gguf") {
                        serde_json::to_vec(&hf_hits).unwrap()
                    } else if path == "/openapi/v1/models" && query.contains("filter.library=gguf") {
                        serde_json::to_vec(&json!({"success": true, "data": {"models": ms_hits, "total_count": 7}})).unwrap()
                    } else if let Some(repo) = path.strip_prefix("/api/models/").and_then(|r| r.split("/tree/").next()).filter(|_| path.contains("/tree/")) {
                        let entries = if valid(repo) {
                            vec![json!({"type": "file", "path": "model-Q4_0.gguf", "size": gguf.len(), "lfs": {"oid": sha, "size": gguf.len()}})]
                        } else { vec![] };
                        serde_json::to_vec(&entries).unwrap()
                    } else if path.starts_with("/api/models/") && !path.contains("/resolve/") {
                        serde_json::to_vec(&json!({"sha": rev, "downloads": 1, "likes": 0, "tags": ["gguf"], "pipeline_tag": "text-generation"})).unwrap()
                    } else if let Some(repo) = path.strip_prefix("/api/v1/models/").and_then(|r| r.strip_suffix("/repo/files")) {
                        let files: Vec<serde_json::Value> = if valid(repo) {
                            vec![json!({"Path": "model-Q4_0.gguf", "Type": "blob", "Size": gguf.len(), "Sha256": sha})]
                        } else { vec![] };
                        serde_json::to_vec(&json!({"Code": 200, "Success": true, "Data": {"Files": files}})).unwrap()
                    } else if let Some(repo) = path.strip_prefix("/openapi/v1/models/") {
                        if path.ends_with("/revisions") {
                            status = "404 Not Found";
                            Vec::new()
                        } else {
                            serde_json::to_vec(&json!({"success": true, "data": {"id": repo, "tags": ["library:gguf"], "downloads": 1, "likes": 0, "tasks": ["text-generation"], "gated": false, "private": false}})).unwrap()
                        }
                    } else if path.contains("/resolve/") && path.ends_with("model-Q4_0.gguf") {
                        let bytes = &gguf[..];
                        if let Some((a, b)) = range {
                            let end = b.min(bytes.len().saturating_sub(1));
                            status = "206 Partial Content";
                            extra_header = format!("Content-Range: bytes {a}-{end}/{}\r\n", bytes.len());
                            bytes[a.min(bytes.len())..=end.min(bytes.len().saturating_sub(1))].to_vec()
                        } else { bytes.to_vec() }
                    } else {
                        status = "404 Not Found";
                        Vec::new()
                    };
                    let header = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n{extra_header}Connection: close\r\n\r\n", body.len());
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });
        (url, outage)
    }

    #[tokio::test]
    async fn a_search_loads_further_pages_on_demand_with_stable_order_backfill_dedupe_and_an_end() {
        use plinth_hub::gguf::builder::{GgufBuilder, V};
        let gguf = GgufBuilder::new()
            .kv("general.architecture", V::Str("llama".into()))
            .kv("llama.context_length", V::U32(4096))
            .kv("llama.embedding_length", V::U32(256))
            .kv("llama.block_count", V::U32(2))
            .kv("llama.feed_forward_length", V::U32(512))
            .kv("llama.attention.head_count", V::U32(8))
            .kv("llama.attention.head_count_kv", V::U32(4))
            .tensor("blk.0.attn_q.weight", &[256, 256], 2)
            .build(4096);
        let bad: &'static [&'static str] = &["hf/g1", "hf/g3", "hf/g9", "ms/m1"];
        let (url, outage) = search_fixture_server(gguf, bad).await;
        let dir = tempfile::tempdir().unwrap();
        let app = search_fixture_app(dir.path(), &url);
        let repos = |page: &Value| -> Vec<String> {
            page["cards"].as_array().unwrap().iter().map(|c| c["repo"].as_str().unwrap().to_string()).collect()
        };

        // Page one: hf/g1 and hf/g3 fail and are refilled by hf/g6 and hf/g7; the rest wait.
        let p1 = search_page(&app, "pagetest", "trending", None).await.unwrap();
        assert_eq!(repos(&p1), vec!["hf/g0", "hf/g2", "hf/g4", "hf/g5", "hf/g6", "hf/g7"]);
        assert_eq!(p1["has_more"], json!(true));
        let cursor = p1["next"].as_str().expect("a next cursor").to_string();

        // A network outage while loading the next page is named as an error and leaves the cursor
        // retryable: once the registry answers again the same cursor returns that page, not an end.
        outage.store(1, std::sync::atomic::Ordering::SeqCst);
        let failed = search_page(&app, "pagetest", "trending", Some(&cursor)).await;
        assert!(failed.is_err(), "a next page that could not reach the registry must not look empty: {failed:?}");
        let failure = failed.unwrap_err();
        assert!(
            failure.contains("hub_http") || failure.contains("hub_unreachable") || failure.contains("hub_bad_response"),
            "the transient failure keeps its code for the UI: {failure}"
        );
        outage.store(0, std::sync::atomic::Ordering::SeqCst);

        // Page two continues after those hits: hf/g9 fails, hf/g10 fills its slot, order stays ranked.
        let p2 = search_page(&app, "pagetest", "trending", Some(&cursor)).await.unwrap();
        assert_eq!(repos(&p2), vec!["hf/g8", "hf/g10", "hf/g11", "hf/g12", "hf/g13", "hf/g14"]);
        assert_eq!(p2["has_more"], json!(true));

        // Page three reaches the end of Hugging Face and ModelScope's unique matches; the duplicate HF/G0
        // and shared/both rows from ModelScope are never listed a second time. ModelScope's bad ms/m1 is
        // refilled by ms/m2..ms/m4, so the page still fills and the whole list ends here.
        let p3 = search_page(&app, "pagetest", "trending", Some(&cursor)).await.unwrap();
        assert_eq!(repos(&p3), vec!["hf/g15", "shared/both", "ms/m0", "ms/m2", "ms/m3", "ms/m4"]);
        assert_eq!(p3["has_more"], json!(false), "the whole ranked list has been tried");
        assert_eq!(p3["next"], Value::Null);

        // The merged order across pages is HF's ranked order then ModelScope's, with no repeat.
        let all: Vec<String> = [&p1, &p2, &p3].iter().flat_map(|p| repos(p)).collect();
        let mut unique = all.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), all.len(), "no repository is shown on two pages: {all:?}");
        assert_eq!(all.len(), 18, "16 HF hits plus 5 unique ModelScope hits minus 3 failed HF probes");
        let shared = all.iter().filter(|r| r.eq_ignore_ascii_case("shared/both")).count();
        assert_eq!(shared, 1, "a repository found in both registries is shown once");
        let g0 = all.iter().filter(|r| r.eq_ignore_ascii_case("hf/g0")).count();
        assert_eq!(g0, 1, "the ModelScope duplicate HF/G0 is not shown again");
        let m0 = p3["cards"].as_array().unwrap().iter().find(|c| c["repo"] == "ms/m0").unwrap();
        assert_eq!(m0["source"], json!("modelscope"));
        // Source order is stable: HF cards on page 1, ModelScope cards after the HF tail.
        let p3_sources: Vec<&str> = p3["cards"].as_array().unwrap().iter().map(|c| c["source"].as_str().unwrap()).collect();
        assert_eq!(p3_sources, vec!["huggingface", "huggingface", "modelscope", "modelscope", "modelscope", "modelscope"]);

        // An expired or unknown cursor ends quietly, never showing cards from another query.
        let end = search_page(&app, "other", "trending", Some("search-does-not-exist")).await.unwrap();
        assert!(repos(&end).is_empty());
        assert_eq!(end["next"], Value::Null);
        // Asking past the end of the list with the same cursor is also a quiet end.
        let end = search_page(&app, "pagetest", "trending", Some(&cursor)).await.unwrap();
        assert!(repos(&end).is_empty());
        assert_eq!(end["has_more"], json!(false));
    }

    #[tokio::test]
    async fn a_partial_next_page_outage_keeps_the_cursor_retryable() {
        use plinth_hub::gguf::builder::{GgufBuilder, V};
        let gguf = GgufBuilder::new()
            .kv("general.architecture", V::Str("llama".into()))
            .kv("llama.context_length", V::U32(4096))
            .kv("llama.embedding_length", V::U32(256))
            .kv("llama.block_count", V::U32(2))
            .kv("llama.feed_forward_length", V::U32(512))
            .kv("llama.attention.head_count", V::U32(8))
            .kv("llama.attention.head_count_kv", V::U32(4))
            .tensor("blk.0.attn_q.weight", &[256, 256], 2)
            .build(4096);
        let bad: &'static [&'static str] = &["hf/g1", "hf/g3", "hf/g9", "ms/m1"];
        let (url, outage) = search_fixture_server(gguf, bad).await;
        let dir = tempfile::tempdir().unwrap();
        let app = search_fixture_app(dir.path(), &url);
        let repos = |page: &Value| -> Vec<String> {
            page["cards"].as_array().unwrap().iter().map(|c| c["repo"].as_str().unwrap().to_string()).collect()
        };
        let p1 = search_page(&app, "pagetest", "trending", None).await.unwrap();
        assert_eq!(repos(&p1), vec!["hf/g0", "hf/g2", "hf/g4", "hf/g5", "hf/g6", "hf/g7"]);
        let cursor = p1["next"].as_str().expect("a next cursor").to_string();
        // Connectivity drops after the first probe of the next page has already answered: one card can
        // be shown, the other probes and every refill fail with a transient 503.
        outage.store(2, std::sync::atomic::Ordering::SeqCst);
        let failed = search_page(&app, "pagetest", "trending", Some(&cursor)).await;
        outage.store(0, std::sync::atomic::Ordering::SeqCst);
        if let Ok(page) = &failed {
            panic!("partial outage returned a successful page: {page}");
        }
        let failure = failed.unwrap_err();
        assert!(failure.contains("hub_http") || failure.contains("hub_unreachable") || failure.contains("hub_bad_response"), "{failure}");
        // After reconnecting the same cursor still returns the complete second page and the tail.
        let p2 = search_page(&app, "pagetest", "trending", Some(&cursor)).await.unwrap();
        assert_eq!(repos(&p2), vec!["hf/g8", "hf/g10", "hf/g11", "hf/g12", "hf/g13", "hf/g14"]);
        assert_eq!(p2["has_more"], json!(true));
        let p3 = search_page(&app, "pagetest", "trending", Some(&cursor)).await.unwrap();
        assert_eq!(repos(&p3), vec!["hf/g15", "shared/both", "ms/m0", "ms/m2", "ms/m3", "ms/m4"]);
        assert_eq!(p3["has_more"], json!(false));
        let all: Vec<String> = [&p1, &p2, &p3].iter().flat_map(|p| repos(p)).collect();
        let mut unique = all.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), all.len(), "no repeat: {all:?}");
        assert_eq!(all.len(), 18, "nothing lost after the outage: {all:?}");
    }

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum ScriptedProbeOutcome {
        Ok,
        Outage503,
        NoGguf,
    }

    type ScriptedProbes = std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, (ScriptedProbeOutcome, u64)>>>;

    fn scripted_test_gguf() -> Vec<u8> {
        use plinth_hub::gguf::builder::{GgufBuilder, V};
        GgufBuilder::new()
            .kv("general.architecture", V::Str("llama".into()))
            .kv("llama.context_length", V::U32(4096))
            .kv("llama.embedding_length", V::U32(256))
            .kv("llama.block_count", V::U32(2))
            .kv("llama.feed_forward_length", V::U32(512))
            .kv("llama.attention.head_count", V::U32(8))
            .kv("llama.attention.head_count_kv", V::U32(4))
            .tensor("blk.0.attn_q.weight", &[256, 256], 2)
            .build(4096)
    }

    /// Loopback Hub fixture with one scripted outcome per repository. A delayed failure lets a test
    /// fix which error finishes last, so the old single `last_err` overwrite is deterministic.
    async fn scripted_probe_server(gguf: Vec<u8>, repos: &[(&str, ScriptedProbeOutcome, u64)]) -> (String, ScriptedProbes) {
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        let sha = plinth_core::hash::sha256_bytes(&gguf);
        let rev = "0123456789abcdef0123456789abcdef01234567";
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let gguf = Arc::new(gguf);
        let state: ScriptedProbes = Arc::new(Mutex::new(repos.iter().map(|(repo, outcome, delay)| (repo.to_string(), (*outcome, *delay))).collect::<HashMap<_, _>>()));
        let state_server = state.clone();
        let hit_ids: Vec<String> = repos.iter().map(|(repo, _, _)| (*repo).to_string()).collect();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let gguf = gguf.clone();
                let sha = sha.clone();
                let state = state_server.clone();
                let hit_ids = hit_ids.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut chunk = [0u8; 4096];
                    while !request.ends_with(b"\r\n\r\n") {
                        let Ok(n) = socket.read(&mut chunk).await else { return };
                        if n == 0 { return; }
                        request.extend_from_slice(&chunk[..n]);
                    }
                    let text = String::from_utf8_lossy(&request).to_string();
                    let target = text.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
                    let (path, query) = target.split_once('?').unwrap_or((target, ""));
                    let repo = path
                        .strip_prefix("/api/models/")
                        .map(|rest| {
                            let end = rest.find("/tree/").or_else(|| rest.find("/resolve/")).or_else(|| rest.find("/revision/")).unwrap_or(rest.len());
                            &rest[..end]
                        })
                        .or_else(|| path.strip_prefix('/').and_then(|rest| rest.split("/resolve/").next()).filter(|_| path.contains("/resolve/")));
                    let (outcome, delay) = repo.and_then(|r| state.lock().unwrap().get(r).cloned()).unwrap_or((ScriptedProbeOutcome::Ok, 0));
                    if outcome == ScriptedProbeOutcome::Outage503 {
                        if delay > 0 && path.contains("/tree/") {
                            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                        }
                        let body = b"{\"error\":\"outage\"}";
                        let header = format!("HTTP/1.1 503 Service Unavailable\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        let _ = socket.write_all(header.as_bytes()).await;
                        let _ = socket.write_all(body).await;
                        return;
                    }
                    let range = text.lines().find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        if !k.eq_ignore_ascii_case("range") { return None; }
                        let spec = v.trim().strip_prefix("bytes=")?;
                        let (a, b) = spec.split_once('-')?;
                        Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?))
                    });
                    let mut status = "200 OK";
                    let mut extra_header = String::new();
                    let body: Vec<u8> = if path == "/api/models" && query.contains("filter=gguf") {
                        let hits: Vec<Value> = hit_ids.iter().enumerate().map(|(i, id)| json!({"id": id, "downloads": 1000 - i, "tags": ["gguf"]})).collect();
                        serde_json::to_vec(&hits).unwrap()
                    } else if path == "/openapi/v1/models" && query.contains("filter.library=gguf") {
                        serde_json::to_vec(&json!({"success": true, "data": {"models": [], "total_count": 0}})).unwrap()
                    } else if repo.is_some() {
                        if path.contains("/tree/") {
                            if outcome == ScriptedProbeOutcome::NoGguf && delay > 0 {
                                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                            }
                            let entries = if outcome == ScriptedProbeOutcome::NoGguf {
                                vec![]
                            } else {
                                vec![json!({"type": "file", "path": "model-Q4_0.gguf", "size": gguf.len(), "lfs": {"oid": sha, "size": gguf.len()}})]
                            };
                            serde_json::to_vec(&entries).unwrap()
                        } else if path.contains("/resolve/") && path.ends_with("model-Q4_0.gguf") {
                            let bytes = &gguf[..];
                            if let Some((a, b)) = range {
                                let end = b.min(bytes.len().saturating_sub(1));
                                status = "206 Partial Content";
                                extra_header = format!("Content-Range: bytes {a}-{end}/{}\r\n", bytes.len());
                                bytes[a.min(bytes.len())..=end.min(bytes.len().saturating_sub(1))].to_vec()
                            } else {
                                bytes.to_vec()
                            }
                        } else if !path.contains("/resolve/") {
                            serde_json::to_vec(&json!({"sha": rev, "downloads": 1, "likes": 0, "tags": ["gguf"], "pipeline_tag": "text-generation"})).unwrap()
                        } else {
                            status = "404 Not Found";
                            Vec::new()
                        }
                    } else {
                        status = "404 Not Found";
                        Vec::new()
                    };
                    let header = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n{extra_header}Connection: close\r\n\r\n", body.len());
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });
        (url, state)
    }

    fn seed_search_session(app: &Arc<App>, cursor: &str, repos: &[&str]) {
        let hits = repos
            .iter()
            .map(|id| {
                (
                    discovery::ModelHit {
                        id: (*id).to_string(),
                        downloads: 0,
                        likes: 0,
                        trending_score: None,
                        pipeline_tag: None,
                        library_name: None,
                        created_at: None,
                        is_gguf: true,
                        base_model: None,
                        relation: None,
                        quant_tags: vec![],
                    },
                    RepoSource::HuggingFace,
                )
            })
            .collect();
        app.searches.lock().unwrap().push_front(Arc::new(SearchSession {
            cursor: cursor.to_string(),
            state: tokio::sync::Mutex::new(SearchState { hits, next: 0, partial_first_page: false }),
        }));
    }

    fn page_repos(page: &Value) -> Vec<String> {
        page["cards"].as_array().unwrap().iter().map(|c| c["repo"].as_str().unwrap().to_string()).collect()
    }

    fn scripted_search_app(dir: &std::path::Path, url: &str) -> Arc<App> {
        let app = search_fixture_app(dir, url);
        // The probe fixture answers one attempt per request, so the scripted delay decides which
        // failure finishes last instead of a 300 ms client retry backoff.
        let cfg = plinth_hub::HubConfig {
            endpoints: vec![url.to_string()],
            retries: 0,
            retry_backoff: std::time::Duration::ZERO,
            request_timeout: std::time::Duration::from_secs(25),
            ..plinth_hub::HubConfig::default()
        };
        *app.hub.lock().unwrap() = Some(Arc::new(plinth_hub::HfClient::new(cfg).unwrap()));
        app
    }

    async fn recover_outage(state: &ScriptedProbes, repo: &str) {
        state.lock().unwrap().insert(repo.to_string(), (ScriptedProbeOutcome::Ok, 0));
    }

    async fn first_page_short_case(repos: &[(&str, ScriptedProbeOutcome, u64)], expected_initial: &[&str], expected_after_recovery: &[&str]) {
        let (url, state) = scripted_probe_server(scripted_test_gguf(), repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        let first = search_page(&app, "scripted", "trending", None).await.expect("a partial first page keeps its usable cards");
        assert_eq!(page_repos(&first), expected_initial.iter().map(|r| r.to_string()).collect::<Vec<_>>());
        assert_eq!(first["has_more"], json!(true));
        let cursor = first["next"].as_str().expect("the partial page keeps a retry cursor").to_string();
        // An explicit retry during the outage names the transient error and keeps the partial cards' cursor.
        let failed = search_page(&app, "scripted", "trending", Some(&cursor)).await;
        let failure = failed.expect_err("a transient failure must not be hidden by a later permanent error");
        assert!(transient_probe_error(&failure), "the transient error is preserved: {failure}");
        assert_ne!(error_code(&failure), "card_no_gguf", "a permanent card error must not replace the transient one: {failure}");
        recover_outage(&state, repos.iter().find(|(_, outcome, _)| *outcome == ScriptedProbeOutcome::Outage503).unwrap().0).await;
        let recovered = search_page(&app, "scripted", "trending", Some(&cursor)).await.unwrap();
        assert_eq!(page_repos(&recovered), expected_after_recovery.iter().map(|r| r.to_string()).collect::<Vec<_>>());
        assert_eq!(recovered["replace"], json!(true), "the recovered page replaces the partial page so cards keep ranked order");
        assert_eq!(recovered["has_more"], json!(false));
        assert_eq!(recovered["next"], Value::Null);
        let end = search_page(&app, "scripted", "trending", Some(&cursor)).await.unwrap();
        assert!(page_repos(&end).is_empty(), "a finished cursor does not repeat results: {end}");
        assert_eq!(end["next"], Value::Null);
    }

    #[tokio::test]
    async fn a_partial_first_page_shows_usable_cards_and_retries_after_the_outage() {
        let repos = [
            ("hf/ok1", ScriptedProbeOutcome::Ok, 0),
            ("hf/outage", ScriptedProbeOutcome::Outage503, 0),
            ("hf/bad", ScriptedProbeOutcome::NoGguf, 0),
            ("hf/ok2", ScriptedProbeOutcome::Ok, 0),
        ];
        let (url, state) = scripted_probe_server(scripted_test_gguf(), &repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        let first = search_page(&app, "firstpage", "trending", None).await.expect("a partial first page keeps its usable cards");
        assert_eq!(page_repos(&first), vec!["hf/ok1", "hf/ok2"]);
        assert_eq!(first["has_more"], json!(true));
        let cursor = first["next"].as_str().expect("a retry cursor").to_string();
        assert!(cursor.starts_with("search-"));
        // The retry while the registry is still down is explicit: same cursor, transient error, no duplicate cards.
        let failed = search_page(&app, "firstpage", "trending", Some(&cursor)).await;
        let failure = failed.expect_err("a retry during the outage reports the transient error");
        assert!(transient_probe_error(&failure), "{failure}");
        recover_outage(&state, "hf/outage").await;
        let recovered = search_page(&app, "firstpage", "trending", Some(&cursor)).await.unwrap();
        assert_eq!(page_repos(&recovered), vec!["hf/ok1", "hf/outage", "hf/ok2"]);
        assert_eq!(recovered["replace"], json!(true));
        assert_eq!(recovered["has_more"], json!(false));
        assert_eq!(recovered["next"], Value::Null);
        let end = search_page(&app, "firstpage", "trending", Some(&cursor)).await.unwrap();
        assert!(page_repos(&end).is_empty());
        assert_eq!(end["next"], Value::Null);
    }

    #[tokio::test]
    async fn a_recovered_first_page_advances_to_the_tail_and_ends_without_retrying_forever() {
        let repos = [
            ("hf/ok0", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok1", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok2", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok3", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok4", ScriptedProbeOutcome::Ok, 0),
            ("hf/outage", ScriptedProbeOutcome::Outage503, 0),
            ("hf/bad1", ScriptedProbeOutcome::NoGguf, 0),
            ("hf/bad2", ScriptedProbeOutcome::NoGguf, 0),
            ("hf/bad3", ScriptedProbeOutcome::NoGguf, 0),
        ];
        let (url, state) = scripted_probe_server(scripted_test_gguf(), &repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        let first = search_page(&app, "firstpage", "trending", None).await.expect("a partial first page keeps its usable cards");
        assert_eq!(page_repos(&first), vec!["hf/ok0", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4"]);
        let cursor = first["next"].as_str().expect("a retry cursor").to_string();
        recover_outage(&state, "hf/outage").await;
        let recovered = search_page(&app, "firstpage", "trending", Some(&cursor)).await.unwrap();
        assert_eq!(page_repos(&recovered), vec!["hf/ok0", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4", "hf/outage"]);
        assert_eq!(recovered["replace"], json!(true));
        assert_eq!(recovered["has_more"], json!(true));
        assert_eq!(recovered["next"].as_str(), Some(cursor.as_str()));
        // The tail contains only permanent failures: it is consumed and ends, never retried in a loop.
        let tail = search_page(&app, "firstpage", "trending", Some(&cursor)).await.unwrap();
        assert!(page_repos(&tail).is_empty());
        assert_eq!(tail["has_more"], json!(false));
        assert_eq!(tail["next"], Value::Null);
        assert_ne!(tail["replace"], json!(true));
        let end = search_page(&app, "firstpage", "trending", Some(&cursor)).await.unwrap();
        assert!(page_repos(&end).is_empty());
        assert_eq!(end["next"], Value::Null);
    }

    #[tokio::test]
    async fn an_all_offline_first_page_stays_an_error_and_a_new_search_recovers() {
        let repos = [
            ("hf/a", ScriptedProbeOutcome::Outage503, 0),
            ("hf/b", ScriptedProbeOutcome::Outage503, 0),
        ];
        let (url, state) = scripted_probe_server(scripted_test_gguf(), &repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        let failed = search_page(&app, "firstpage", "trending", None).await;
        let failure = failed.expect_err("an all-offline first page must not look like a usable empty page");
        assert!(transient_probe_error(&failure), "{failure}");
        recover_outage(&state, "hf/a").await;
        recover_outage(&state, "hf/b").await;
        let recovered = search_page(&app, "firstpage", "trending", None).await.unwrap();
        assert_eq!(page_repos(&recovered), vec!["hf/a", "hf/b"]);
        assert_eq!(recovered["has_more"], json!(false));
        assert_eq!(recovered["next"], Value::Null);
        assert_ne!(recovered["replace"], json!(true), "a fresh search is not a retry replacement");
    }

    #[tokio::test]
    async fn a_permanent_failure_first_page_keeps_usable_cards_and_ends_without_retry() {
        let repos = [
            ("hf/bad1", ScriptedProbeOutcome::NoGguf, 0),
            ("hf/ok", ScriptedProbeOutcome::Ok, 0),
            ("hf/bad2", ScriptedProbeOutcome::NoGguf, 0),
        ];
        let (url, _) = scripted_probe_server(scripted_test_gguf(), &repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        let page = search_page(&app, "firstpage", "trending", None).await.unwrap();
        assert_eq!(page_repos(&page), vec!["hf/ok"]);
        assert_eq!(page["has_more"], json!(false));
        assert_eq!(page["next"], Value::Null);
        assert_ne!(page["replace"], json!(true));
    }

    #[tokio::test]
    async fn a_partial_first_page_keeps_a_transient_failure_before_a_permanent_one() {
        first_page_short_case(
            &[("hf/ok", ScriptedProbeOutcome::Ok, 0), ("hf/outage", ScriptedProbeOutcome::Outage503, 0), ("hf/bad", ScriptedProbeOutcome::NoGguf, 150)],
            &["hf/ok"],
            &["hf/ok", "hf/outage"],
        )
        .await;
    }

    #[tokio::test]
    async fn a_partial_first_page_keeps_a_transient_failure_after_a_permanent_one() {
        first_page_short_case(
            &[("hf/ok", ScriptedProbeOutcome::Ok, 0), ("hf/bad", ScriptedProbeOutcome::NoGguf, 0), ("hf/outage", ScriptedProbeOutcome::Outage503, 150)],
            &["hf/ok"],
            &["hf/ok", "hf/outage"],
        )
        .await;
    }

    #[tokio::test]
    async fn a_first_page_partial_outage_does_not_share_state_with_another_query() {
        let repos = [
            ("hf/a", ScriptedProbeOutcome::Ok, 0),
            ("hf/b", ScriptedProbeOutcome::Outage503, 0),
        ];
        let (url, state) = scripted_probe_server(scripted_test_gguf(), &repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        let first = search_page(&app, "query-one", "trending", None).await.expect("partial first page keeps usable cards");
        let cursor = first["next"].as_str().expect("retry cursor").to_string();
        // A second query gets its own session and cursor while the first one is still retryable.
        let second = search_page(&app, "query-two", "trending", None).await.expect("another query has its own first page");
        let second_cursor = second["next"].as_str().expect("second query retry cursor").to_string();
        assert_ne!(cursor, second_cursor);
        recover_outage(&state, "hf/b").await;
        let recovered = search_page(&app, "query-one", "trending", Some(&cursor)).await.unwrap();
        assert_eq!(page_repos(&recovered), vec!["hf/a", "hf/b"]);
        assert_eq!(recovered["replace"], json!(true));
        assert_eq!(recovered["next"], Value::Null);
    }

    fn error_code(err: &str) -> String {
        serde_json::from_str::<Value>(err).ok().and_then(|v| v["code"].as_str().map(str::to_string)).unwrap_or_default()
    }

    async fn short_page_case(repos: &[(&str, ScriptedProbeOutcome, u64)], expected_after_recovery: &[&str]) {
        let (url, state) = scripted_probe_server(scripted_test_gguf(), repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = search_fixture_app(dir.path(), &url);
        // The probe fixture answers one attempt per request, so the scripted delay decides which
        // failure finishes last instead of a 300 ms client retry backoff.
        let cfg = plinth_hub::HubConfig {
            endpoints: vec![url.clone()],
            retries: 0,
            retry_backoff: std::time::Duration::ZERO,
            request_timeout: std::time::Duration::from_secs(25),
            ..plinth_hub::HubConfig::default()
        };
        *app.hub.lock().unwrap() = Some(Arc::new(plinth_hub::HfClient::new(cfg).unwrap()));
        let cursor = "search-short-page";
        seed_search_session(&app, cursor, &repos.iter().map(|(repo, _, _)| *repo).collect::<Vec<_>>());
        let failed = search_page(&app, "scripted", "trending", Some(cursor)).await;
        let failure = failed.expect_err("a transient failure must not be hidden by a later permanent error");
        assert!(transient_probe_error(&failure), "the transient error is preserved: {failure}");
        assert_ne!(error_code(&failure), "card_no_gguf", "a permanent card error must not replace the transient one: {failure}");
        state.lock().unwrap().insert(repos.iter().find(|(_, outcome, _)| *outcome == ScriptedProbeOutcome::Outage503).unwrap().0.to_string(), (ScriptedProbeOutcome::Ok, 0));
        let recovered = search_page(&app, "scripted", "trending", Some(cursor)).await.unwrap();
        assert_eq!(page_repos(&recovered), expected_after_recovery.iter().map(|r| r.to_string()).collect::<Vec<_>>());
        assert_eq!(recovered["has_more"], json!(false));
        assert_eq!(recovered["next"], Value::Null);
    }

    #[tokio::test]
    async fn a_short_page_with_a_success_keeps_a_transient_failure_before_a_permanent_one() {
        // The permanent failure finishes last on the old head and overwrote the 503 in `last_err`.
        short_page_case(&[("hf/ok", ScriptedProbeOutcome::Ok, 0), ("hf/outage", ScriptedProbeOutcome::Outage503, 0), ("hf/bad", ScriptedProbeOutcome::NoGguf, 150)], &["hf/ok", "hf/outage"]).await;
    }

    #[tokio::test]
    async fn a_short_page_with_a_success_keeps_a_transient_failure_after_a_permanent_one() {
        short_page_case(&[("hf/ok", ScriptedProbeOutcome::Ok, 0), ("hf/bad", ScriptedProbeOutcome::NoGguf, 0), ("hf/outage", ScriptedProbeOutcome::Outage503, 150)], &["hf/ok", "hf/outage"]).await;
    }

    #[tokio::test]
    async fn an_all_failure_short_page_keeps_a_transient_failure_before_a_permanent_one() {
        short_page_case(&[("hf/outage", ScriptedProbeOutcome::Outage503, 0), ("hf/bad", ScriptedProbeOutcome::NoGguf, 150)], &["hf/outage"]).await;
    }

    #[tokio::test]
    async fn an_all_failure_short_page_keeps_a_transient_failure_after_a_permanent_one() {
        short_page_case(&[("hf/bad", ScriptedProbeOutcome::NoGguf, 0), ("hf/outage", ScriptedProbeOutcome::Outage503, 150)], &["hf/outage"]).await;
    }

    #[tokio::test]
    async fn a_pure_permanent_short_page_still_ends_without_a_retry() {
        let (url, _) = scripted_probe_server(scripted_test_gguf(), &[("hf/ok", ScriptedProbeOutcome::Ok, 0), ("hf/bad1", ScriptedProbeOutcome::NoGguf, 0), ("hf/bad2", ScriptedProbeOutcome::NoGguf, 0)]).await;
        let dir = tempfile::tempdir().unwrap();
        let app = search_fixture_app(dir.path(), &url);
        let mixed = "search-permanent-mixed";
        seed_search_session(&app, mixed, &["hf/ok", "hf/bad1", "hf/bad2"]);
        let page = search_page(&app, "scripted", "trending", Some(mixed)).await.unwrap();
        assert_eq!(page_repos(&page), vec!["hf/ok"]);
        assert_eq!(page["has_more"], json!(false));
        assert_eq!(page["next"], Value::Null);
        let all_bad = "search-permanent-all-bad";
        seed_search_session(&app, all_bad, &["hf/bad1", "hf/bad2"]);
        let page = search_page(&app, "scripted", "trending", Some(all_bad)).await.unwrap();
        assert!(page_repos(&page).is_empty());
        assert_eq!(page["has_more"], json!(false));
        assert_eq!(page["next"], Value::Null);
    }

    #[tokio::test]
    async fn a_full_page_with_a_transient_failure_keeps_the_failed_hit_retryable() {
        let repos = [
            ("hf/ok0", ScriptedProbeOutcome::Ok, 0),
            ("hf/outage", ScriptedProbeOutcome::Outage503, 0),
            ("hf/ok1", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok2", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok3", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok4", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok5", ScriptedProbeOutcome::Ok, 0),
        ];
        let (url, state) = scripted_probe_server(scripted_test_gguf(), &repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        // Six probes can still fill the page while one earlier ranked hit is only temporarily down.
        let first = search_page(&app, "fullpage", "trending", None).await.expect("a full page still shows usable cards");
        assert_eq!(page_repos(&first), vec!["hf/ok0", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4", "hf/ok5"]);
        let cursor = first["next"].as_str().expect("the transient failure keeps a retry cursor even when the page fills");
        recover_outage(&state, "hf/outage").await;
        let recovered = search_page(&app, "fullpage", "trending", Some(cursor)).await.unwrap();
        assert_eq!(page_repos(&recovered), vec!["hf/ok0", "hf/outage", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4"]);
        assert_eq!(recovered["replace"], json!(true));
        assert_eq!(recovered["has_more"], json!(true));
        let next = recovered["next"].as_str().expect("the tail hit stays available");
        let tail = search_page(&app, "fullpage", "trending", Some(next)).await.unwrap();
        assert_eq!(page_repos(&tail), vec!["hf/ok5"]);
        assert_eq!(tail["has_more"], json!(false));
        assert_eq!(tail["next"], Value::Null);
    }
}
