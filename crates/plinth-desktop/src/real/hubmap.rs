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
        let pack = if rep.source == RepoSource::ModelScope && id == EngineId::Ninfer {
            // ModelScope search is GGUF-only; a direct ModelScope NInfer link still explains the
            // limitation on the card before preparation would refuse the pack.
            Err(Coded::new(Code::HubPackUnavailable).with("file", file.path.as_str()).with("engine", id.label())
                .with("detail", "NInfer native packs are downloaded from Hugging Face only; open the same model on Hugging Face."))
        } else {
            native_hub::candidate(rep, file).and_then(|pack| {
                native_hub::support(app, root, facts, &file.path, id)?;
                Ok(pack)
            })
        };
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
        engine_fields(&engine_order(app, root, facts, &ModelShape { architecture: Some(m.architecture.clone()), native_pack: false, basalt_pack: false, ninfer_pack: false }))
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
    let fields = engine_fields(&engine_order(app, root, facts, &ModelShape { architecture: Some(e.architecture.clone()), native_pack: false, basalt_pack: false, ninfer_pack: false }));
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
/// One page's total probe budget.
const SEARCH_PAGE_DEADLINE: Duration = Duration::from_secs(40);
/// Pending retries get a bounded slice of a page so a stalled retry cannot hold the whole page.
const SEARCH_RETRY_WINDOW: Duration = Duration::from_secs(2);

struct SearchState {
    hits: Vec<(discovery::ModelHit, RepoSource)>,
    /// First hit not yet tried in ranked order. Transient failures never rewind this cursor, so one
    /// persistently unavailable repository cannot block later healthy hits and other sources (#294).
    next: usize,
    /// Hits that failed transiently and have not been shown yet. They are retried separately from
    /// `next`, at their original ranked position.
    pending: std::collections::BTreeSet<usize>,
    /// Cards already returned to the UI, by ranked hit index, so recovering a pending hit can
    /// replace the displayed list in original order without dropping pages already shown.
    delivered: std::collections::BTreeMap<usize, Value>,
    /// The first page answered with usable cards while a transient failure stayed pending. Its
    /// completed retry replaces the partial first view in ranked order (#294).
    partial_first_page: bool,
    /// Rotation into the sorted pending set, so stalled retries do not always retry the same hits
    /// first across repeated Load more clicks.
    retry_start: usize,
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
    has_more: bool,
    last_err: Option<String>,
    transient_err: Option<String>,
    replace: bool,
    /// Probes were canceled before finishing (the page deadline or a bounded retry window) and
    /// the page did not produce its cards; a continuation must report this instead of an empty
    /// success, while the session keeps its cursor and pending hits.
    timed_out: bool,
}

fn search_page_json(cards: Vec<Value>, next: Option<String>) -> Value {
    json!({ "cards": cards, "next": next, "has_more": next.is_some() })
}

fn search_page_replace_json(cards: Vec<Value>, next: Option<String>) -> Value {
    json!({ "cards": cards, "next": next, "has_more": next.is_some(), "replace": true })
}

/// A probe failed because the registry could not be reached or answered badly, not because the
/// repository has no usable model. Such hits stay pending for retry after the network returns
/// instead of treating the outage as the end of the list or blocking forward pagination.
fn transient_probe_error(err: &str) -> bool {
    let code = serde_json::from_str::<Value>(err).ok().and_then(|v| v.get("code").and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
    matches!(code.as_str(), "hub_unreachable" | "hub_timeout" | "hub_http" | "hub_bad_response" | "hub_io")
}

async fn probe_search_hit(app: Arc<App>, root: std::path::PathBuf, hw: Hardware, facts: HardwareFacts, repo: String, source: RepoSource) -> Result<Value, String> {
    let (rep, _) = probe_cached_source(&app, &repo, "main", Some(source)).await?;
    card_from_probe(&app, &root, &rep, &hw, &facts)
}

/// Probe one further page of `session`'s hits. The session lock is held across probing so two calls
/// for the same cursor cannot deliver the same hit twice; a new query uses a new session and never
/// waits on this one. One page deadline bounds the whole page; a forward-only page keeps the
/// `discovery::probe_page_errors` backfill (#304), and a pending-only page retries up to the page
/// target. When both lanes have work they share the total concurrency and deadline, while pending
/// retries are capped and get only a bounded slice of the page, so stalled retries cannot occupy
/// every probe slot and leave healthy forward hits untried (#294).
///
/// Failed probes are refilled from the following forward hits, preserving hit order. Pending
/// transient failures are retried at their original rank while the forward cursor advances past
/// every forward hit this page finished probing; a forward probe canceled by the page deadline is
/// kept pending instead of being silently consumed. A full page therefore still returns its healthy
/// cards when another hit is down, and later pages remain reachable. When a pending hit recovers,
/// the response replaces the displayed list with every delivered card in ranked order, so nothing
/// is duplicated, omitted or lost from earlier pages.
async fn probe_session_page(app: &Arc<App>, session: &Arc<SearchSession>, root: &std::path::Path, hw: &Hardware, facts: &HardwareFacts, target: usize, page_budget: Duration) -> ProbedPage {
    let mut state = session.state.lock().await;
    let total = state.hits.len();
    let start = state.next.min(total);
    let was_partial_first_page = state.partial_first_page;
    let has_pending = !state.pending.is_empty();
    if target == 0 || (start >= total && !has_pending) {
        return ProbedPage { cards: vec![], has_more: false, last_err: None, transient_err: None, replace: false, timed_out: false };
    }
    let mut pending: Vec<usize> = state.pending.iter().copied().filter(|i| *i < total).collect();
    let pending_total = pending.len();
    if pending_total > 1 {
        state.retry_start %= pending_total;
        pending.rotate_left(state.retry_start);
    }
    let pending_len = pending.len();
    let forward_len = total - start;
    let mut pending_items: Vec<(usize, String, RepoSource)> = Vec::with_capacity(pending_len);
    for &idx in &pending {
        let (h, source) = &state.hits[idx];
        pending_items.push((idx, h.id.clone(), *source));
    }
    let mut forward_items: Vec<(usize, String, RepoSource)> = Vec::with_capacity(forward_len);
    for idx in start..total {
        let (h, source) = &state.hits[idx];
        forward_items.push((idx, h.id.clone(), *source));
    }
    let deadline = tokio::time::Instant::now() + page_budget;
    let (app_c, root_c, hw_c, facts_c) = (app.clone(), root.to_path_buf(), hw.clone(), facts.clone());
    let mut got: Vec<(usize, Value)> = Vec::new();
    let mut errors: Vec<(usize, bool, String)> = Vec::new();
    let mut forward_started = 0usize;
    let mut pending_attempted = 0usize;
    let mut timed_out_forward: Vec<usize> = Vec::new();
    let deadline_expired: bool;

    if pending_len == 0 {
        // Forward-only page: the original #304 probe_page_errors scheduler, unchanged.
        let todo = Arc::new(forward_items.clone());
        let todo_probe = todo.clone();
        let (app, root, hw, facts) = (app_c.clone(), root_c.clone(), hw_c.clone(), facts_c.clone());
        let probe = move |j: usize| {
            let (app, root, hw, facts) = (app.clone(), root.clone(), hw.clone(), facts.clone());
            let (_, repo, source) = todo_probe[j].clone();
            async move { probe_search_hit(app, root, hw, facts, repo, source).await }
        };
        let (got_rel, consumed, errors_rel) = discovery::probe_page_errors(forward_len, 0, target, deadline, probe).await;
        got = got_rel.into_iter().map(|(j, v)| (forward_items[j].0, v)).collect();
        errors = errors_rel.into_iter().map(|(j, e)| (forward_items[j].0, false, e)).collect();
        forward_started = consumed.min(forward_len);
        // A probe that started but was still running at the deadline was canceled without a
        // result. It is neither delivered nor permanently failed, so keep it retryable instead
        // of advancing past it and losing the ranked hit forever.
        let mut completed = std::collections::BTreeSet::new();
        completed.extend(got.iter().map(|(idx, _)| *idx));
        completed.extend(errors.iter().map(|(idx, _, _)| *idx));
        timed_out_forward.extend((start..start + forward_started).filter(|idx| !completed.contains(idx)));
        deadline_expired = got.len() < target && !timed_out_forward.is_empty();
    } else if forward_len == 0 {
        // Pending-only last page: retry pending hits up to the page target as before.
        let todo = Arc::new(pending_items.clone());
        let todo_probe = todo.clone();
        let (app, root, hw, facts) = (app_c.clone(), root_c.clone(), hw_c.clone(), facts_c.clone());
        let probe = move |j: usize| {
            let (app, root, hw, facts) = (app.clone(), root.clone(), hw.clone(), facts.clone());
            let (_, repo, source) = todo_probe[j].clone();
            async move { probe_search_hit(app, root, hw, facts, repo, source).await }
        };
        let (got_rel, consumed, errors_rel) = discovery::probe_page_errors(pending_len, 0, target, deadline, probe).await;
        got = got_rel.into_iter().map(|(j, v)| (pending_items[j].0, v)).collect();
        errors = errors_rel.into_iter().map(|(j, e)| (pending_items[j].0, true, e)).collect();
        pending_attempted = consumed.min(pending_len);
        // The pending-only scheduler aborts probes still running at the page deadline without
        // recording an error. Distinguish that from a completed failure: any started pending hit
        // with no result was canceled at the deadline.
        let mut completed = std::collections::BTreeSet::new();
        completed.extend(got.iter().map(|(idx, _)| *idx));
        completed.extend(errors.iter().map(|(idx, _, _)| *idx));
        let unfinished = pending_items[..pending_attempted].iter().any(|(idx, _, _)| !completed.contains(idx));
        deadline_expired = got.len() < target && unfinished;
    } else {
        // Retry and forward lanes share the page deadline and the total concurrency, but pending
        // retries are capped and get a bounded slice of the page so stalled retries cannot
        // occupy every probe slot and leave forward hits untried (#294 follow-up).
        const PENDING_RETRY_SLOTS: usize = 1;
        let retry_window = SEARCH_RETRY_WINDOW.min(page_budget / 2);
        let retry_deadline = (tokio::time::Instant::now() + retry_window).min(deadline);
        let mut retry_open = true;
        let mut pending_next = 0usize;
        let mut forward_next = 0usize;
        let mut deadline_hit = false;
        let mut pending_set: tokio::task::JoinSet<(usize, Result<Value, String>)> = tokio::task::JoinSet::new();
        let mut forward_set: tokio::task::JoinSet<(usize, Result<Value, String>)> = tokio::task::JoinSet::new();
        loop {
            if got.len() >= target {
                break;
            }
            // Successes + in-flight probes never exceed the page target, so filling the page costs
            // no extra probes and an in-flight forward hit is not consumed without being delivered.
            while got.len() + pending_set.len() + forward_set.len() < target {
                if retry_open && pending_next < pending_len && pending_set.len() < PENDING_RETRY_SLOTS {
                    let (hit_idx, repo, source) = pending_items[pending_next].clone();
                    pending_next += 1;
                    pending_attempted += 1;
                    let (app, root, hw, facts) = (app_c.clone(), root_c.clone(), hw_c.clone(), facts_c.clone());
                    pending_set.spawn(async move {
                        let res = probe_search_hit(app, root, hw, facts, repo, source).await;
                        (hit_idx, res)
                    });
                    continue;
                }
                if forward_next < forward_len {
                    let (hit_idx, repo, source) = forward_items[forward_next].clone();
                    forward_next += 1;
                    forward_started += 1;
                    let (app, root, hw, facts) = (app_c.clone(), root_c.clone(), hw_c.clone(), facts_c.clone());
                    forward_set.spawn(async move {
                        let res = probe_search_hit(app, root, hw, facts, repo, source).await;
                        (hit_idx, res)
                    });
                    continue;
                }
                break;
            }
            if pending_set.is_empty() && forward_set.is_empty() {
                break;
            }
            if retry_open && !pending_set.is_empty() && tokio::time::Instant::now() >= retry_deadline {
                retry_open = false;
                pending_set.abort_all();
                while pending_set.join_next().await.is_some() {}
                continue;
            }
            let wake = if retry_open && !pending_set.is_empty() { retry_deadline.min(deadline) } else { deadline };
            let event = tokio::select! {
                res = pending_set.join_next(), if !pending_set.is_empty() => Some((true, res)),
                res = forward_set.join_next(), if !forward_set.is_empty() => Some((false, res)),
                _ = tokio::time::sleep_until(wake) => None,
            };
            match event {
                Some((_, Some(Ok((idx, Ok(card)))))) => got.push((idx, card)),
                Some((is_pending, Some(Ok((idx, Err(err)))))) => errors.push((idx, is_pending, err)),
                Some((_, _)) => {}
                None => {
                    if tokio::time::Instant::now() >= deadline {
                        deadline_hit = true;
                        break;
                    }
                    if retry_open && !pending_set.is_empty() {
                        retry_open = false;
                        pending_set.abort_all();
                        while pending_set.join_next().await.is_some() {}
                    }
                }
            }
        }
        pending_set.abort_all();
        forward_set.abort_all();
        got.sort_by_key(|(idx, _)| *idx);
        errors.sort_by_key(|(idx, _, _)| *idx);
        // The mixed scheduler can also cancel a started forward probe at the page deadline.
        // Successes were delivered and failures were recorded; any other started forward rank
        // stays retryable at its original position rather than being consumed silently.
        let mut completed = std::collections::BTreeSet::new();
        completed.extend(got.iter().map(|(idx, _)| *idx));
        completed.extend(errors.iter().map(|(idx, _, _)| *idx));
        timed_out_forward.extend((start..start + forward_started).filter(|idx| !completed.contains(idx)));
        let unfinished_pending = pending_items[..pending_attempted].iter().any(|(idx, _, _)| !completed.contains(idx));
        deadline_expired = got.len() < target && (deadline_hit || unfinished_pending);
    }

    let last_err = errors.last().map(|(_, _, e)| e.clone());
    let transient_err = errors.iter().find_map(|(_, _, e)| transient_probe_error(e).then(|| e.clone()));
    let last_delivered = state.delivered.keys().next_back().copied();
    let mut recovered = false;
    let mut out_of_order = false;
    let mut new_cards: Vec<(usize, Value)> = Vec::new();
    for (idx, card) in got {
        if state.pending.remove(&idx) {
            recovered = true;
            // Recovered hits belong before an already shown lower-ranked card, so the UI must
            // replace its list to restore original order. Hits after everything shown can append.
            if last_delivered.is_some_and(|last| idx < last) {
                out_of_order = true;
            }
        }
        state.delivered.insert(idx, card.clone());
        new_cards.push((idx, card));
    }
    for (idx, was_pending, err) in errors {
        if was_pending {
            if !transient_probe_error(&err) {
                // A pending hit that is now permanently unusable must not be retried forever.
                state.pending.remove(&idx);
            }
        } else if transient_probe_error(&err) {
            state.pending.insert(idx);
        }
    }
    for idx in timed_out_forward {
        state.pending.insert(idx);
    }
    state.next = start + forward_started.min(forward_len);
    if state.pending.is_empty() {
        state.retry_start = 0;
    } else if pending_attempted > 0 {
        state.retry_start = (state.retry_start + pending_attempted) % state.pending.len();
    } else {
        state.retry_start %= state.pending.len();
    }
    let has_more = state.next < total || !state.pending.is_empty();
    let replace = out_of_order
        || (was_partial_first_page && !new_cards.is_empty() && (recovered || state.pending.is_empty()));
    if state.pending.is_empty() {
        state.partial_first_page = false;
    }
    let cards = if replace {
        state.delivered.values().cloned().collect()
    } else {
        new_cards.sort_by_key(|(idx, _)| *idx);
        new_cards.into_iter().map(|(_, card)| card).collect()
    };
    ProbedPage { cards, has_more, last_err, transient_err, replace, timed_out: deadline_expired }
}

/// Continue a free-text search from an opaque cursor. An unknown or expired cursor ends quietly
/// (no cards, no next), so a stale request can never show cards from another query.
async fn search_more_with_budget(app: &Arc<App>, cursor: &str, page_budget: Duration) -> Result<Value, String> {
    let session = app.searches.lock().unwrap().iter().find(|s| s.cursor == cursor).cloned();
    let Some(session) = session else {
        return Ok(search_page_json(vec![], None));
    };
    let prof = app.hardware().await;
    let hw = hub_hardware(&prof);
    let facts = engine_facts(&prof);
    let root = app.library_root().await;
    let page = probe_session_page(app, &session, &root, &hw, &facts, SEARCH_CARDS, page_budget).await;
    if page.cards.is_empty() {
        if let Some(err) = page.transient_err {
            return Err(err);
        }
        if page.timed_out {
            return Err(errors::coded_string(&Coded::new(Code::HubTimeout)));
        }
    }
    let next = page.has_more.then(|| cursor.to_string());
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
    search_page_with_budget(app, query, sort, cursor, SEARCH_PAGE_DEADLINE).await
}

async fn search_page_with_budget(app: &Arc<App>, query: &str, sort: &str, cursor: Option<&str>, page_budget: Duration) -> Result<Value, String> {
    if let Some(cursor) = cursor.map(str::trim).filter(|c| !c.is_empty()) {
        return search_more_with_budget(app, cursor, page_budget).await;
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
                Ok(c) => discovery::search_models(&c, q, SEARCH_HITS_PER_REGISTRY).await.map_err(|e| errors::from_hub(&e)),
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
        state: tokio::sync::Mutex::new(SearchState { hits: listed, next: 0, pending: std::collections::BTreeSet::new(), delivered: std::collections::BTreeMap::new(), partial_first_page: false, retry_start: 0 }),
    });
    {
        let mut recent = app.searches.lock().unwrap();
        recent.push_front(session.clone());
        while recent.len() > SEARCH_SESSIONS {
            recent.pop_back();
        }
    }
    let page = probe_session_page(app, &session, &root, &hw, &facts, SEARCH_CARDS, page_budget).await;
    if page.cards.is_empty() {
        let last_err = page.transient_err.or(page.last_err).unwrap_or_default();
        if !last_err.is_empty() {
            return Err(last_err);
        }
        if page.timed_out {
            return Err(errors::coded_string(&Coded::new(Code::HubTimeout)));
        }
        return Err(errors::from_hub(&HubError::NotFound { what: q.into() }));
    }
    // A short or full first page with usable cards is shown now, not turned into an error.
    // Pending transient failures keep the same cursor for an explicit retry; forward hits that did
    // not fill this page stay available for later, and recovery replaces the displayed list in
    // ranked order.
    if page.transient_err.is_some() {
        session.state.lock().await.partial_first_page = true;
    }
    let next = page.has_more.then_some(cursor);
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
        // Connectivity drops after the first probe of the next page has already answered: one card
        // is still shown now, while the failed hits stay pending behind the same cursor.
        outage.store(2, std::sync::atomic::Ordering::SeqCst);
        let partial = search_page(&app, "pagetest", "trending", Some(&cursor)).await.expect("usable cards are not discarded by a partial outage");
        outage.store(0, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(repos(&partial), vec!["hf/g8"]);
        assert_eq!(partial["has_more"], json!(true));
        assert_eq!(partial["next"].as_str(), Some(cursor.as_str()));
        // After reconnecting the same cursor retries the pending hits and then reaches the tail.
        let p2 = search_page(&app, "pagetest", "trending", Some(&cursor)).await.unwrap();
        assert_eq!(repos(&p2), vec!["hf/g10", "hf/g11", "hf/g12", "hf/g13", "hf/g14", "hf/g15"]);
        assert_eq!(p2["has_more"], json!(true));
        let p3 = search_page(&app, "pagetest", "trending", Some(&cursor)).await.unwrap();
        assert_eq!(repos(&p3), vec!["shared/both", "ms/m0", "ms/m2", "ms/m3", "ms/m4"]);
        assert_eq!(p3["has_more"], json!(false));
        let all: Vec<String> = [&p1, &partial, &p2, &p3].iter().flat_map(|p| repos(p)).collect();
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
        Missing404,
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
    type ScriptedFilesRequests = std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, usize>>>;

    async fn scripted_probe_server(gguf: Vec<u8>, repos: &[(&str, ScriptedProbeOutcome, u64)]) -> (String, ScriptedProbes) {
        let (url, state, _) = scripted_probe_server_counted(gguf, repos).await;
        (url, state)
    }

    async fn scripted_probe_server_counted(gguf: Vec<u8>, repos: &[(&str, ScriptedProbeOutcome, u64)]) -> (String, ScriptedProbes, ScriptedFilesRequests) {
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
        let files_requests: ScriptedFilesRequests = Arc::new(Mutex::new(HashMap::new()));
        let files_requests_server = files_requests.clone();
        let hf_ids: Vec<String> = repos.iter().filter(|(repo, _, _)| !repo.starts_with("ms/")).map(|(repo, _, _)| (*repo).to_string()).collect();
        let ms_ids: Vec<String> = repos.iter().filter(|(repo, _, _)| repo.starts_with("ms/")).map(|(repo, _, _)| (*repo).to_string()).collect();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let gguf = gguf.clone();
                let sha = sha.clone();
                let state = state_server.clone();
                let hf_ids = hf_ids.clone();
                let ms_ids = ms_ids.clone();
                let files_requests = files_requests_server.clone();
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
                    let hf_repo = path
                        .strip_prefix("/api/models/")
                        .map(|rest| {
                            let end = rest.find("/tree/").or_else(|| rest.find("/resolve/")).or_else(|| rest.find("/revision/")).unwrap_or(rest.len());
                            &rest[..end]
                        })
                        .or_else(|| path.strip_prefix('/').and_then(|rest| rest.split("/resolve/").next()).filter(|_| path.contains("/resolve/")));
                    let ms_repo = path
                        .strip_prefix("/api/v1/models/")
                        .and_then(|rest| rest.strip_suffix("/repo/files"))
                        .or_else(|| path.strip_prefix("/openapi/v1/models/").map(|rest| rest.strip_suffix("/revisions").unwrap_or(rest)));
                    let repo = hf_repo.or(ms_repo);
                    if path.ends_with("/repo/files") {
                        if let Some(repo) = repo {
                            *files_requests.lock().unwrap().entry(repo.to_string()).or_insert(0) += 1;
                        }
                    }
                    let (outcome, delay) = repo.and_then(|r| state.lock().unwrap().get(r).cloned()).unwrap_or((ScriptedProbeOutcome::Ok, 0));
                    if outcome == ScriptedProbeOutcome::Outage503 {
                        if delay > 0 && (path.contains("/tree/") || path.ends_with("/repo/files")) {
                            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                        }
                        let body = b"{\"error\":\"outage\"}";
                        let header = format!("HTTP/1.1 503 Service Unavailable\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        let _ = socket.write_all(header.as_bytes()).await;
                        let _ = socket.write_all(body).await;
                        return;
                    }
                    if outcome == ScriptedProbeOutcome::Ok && delay > 0 && (path.contains("/tree/") || path.ends_with("/repo/files")) {
                        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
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
                        let hits: Vec<Value> = hf_ids.iter().enumerate().map(|(i, id)| json!({"id": id, "downloads": 1000 - i, "tags": ["gguf"]})).collect();
                        serde_json::to_vec(&hits).unwrap()
                    } else if path == "/openapi/v1/models" && query.contains("filter.library=gguf") {
                        let models: Vec<Value> = ms_ids.iter().enumerate().map(|(i, id)| json!({"id": id, "downloads": 1000 - i, "likes": 1, "tags": ["library:gguf"]})).collect();
                        let total = models.len();
                        serde_json::to_vec(&json!({"success": true, "data": {"models": models, "total_count": total}})).unwrap()
                    } else if path.contains("/resolve/") && path.ends_with("model-Q4_0.gguf") {
                        if outcome == ScriptedProbeOutcome::NoGguf {
                            status = "404 Not Found";
                            Vec::new()
                        } else {
                            let bytes = &gguf[..];
                            if let Some((a, b)) = range {
                                let end = b.min(bytes.len().saturating_sub(1));
                                status = "206 Partial Content";
                                extra_header = format!("Content-Range: bytes {a}-{end}/{}\r\n", bytes.len());
                                bytes[a.min(bytes.len())..=end.min(bytes.len().saturating_sub(1))].to_vec()
                            } else {
                                bytes.to_vec()
                            }
                        }
                    } else if let Some(_repo) = path.strip_prefix("/api/v1/models/").and_then(|rest| rest.strip_suffix("/repo/files")) {
                        if outcome == ScriptedProbeOutcome::Missing404 {
                            serde_json::to_vec(&json!({"Code": 404, "Success": false, "Message": "repository not found", "Data": null})).unwrap()
                        } else {
                            let files: Vec<Value> = if outcome == ScriptedProbeOutcome::NoGguf {
                                vec![]
                            } else {
                                vec![json!({"Path": "model-Q4_0.gguf", "Type": "blob", "Size": gguf.len(), "Sha256": sha})]
                            };
                            serde_json::to_vec(&json!({"Code": 200, "Success": true, "Data": {"Files": files}})).unwrap()
                        }
                    } else if let Some(repo) = path.strip_prefix("/openapi/v1/models/") {
                        if path.ends_with("/revisions") {
                            status = "404 Not Found";
                            Vec::new()
                        } else {
                            let repo = repo.strip_suffix("/revisions").unwrap_or(repo);
                            serde_json::to_vec(&json!({"success": true, "data": {"id": repo, "tags": ["library:gguf"], "downloads": 1, "likes": 0, "tasks": ["text-generation"], "gated": false, "private": false}})).unwrap()
                        }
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
        (url, state, files_requests)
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
            state: tokio::sync::Mutex::new(SearchState { hits, next: 0, pending: std::collections::BTreeSet::new(), delivered: std::collections::BTreeMap::new(), partial_first_page: false, retry_start: 0 }),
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
            // Keep the fixture HTTP pool wide enough that probe-slot concurrency, not the
            // client's request semaphore, decides which scripted delays overlap.
            max_concurrency: 64,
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
        // The permanent tail was consumed with the first page; recovery ends without retrying it.
        assert_eq!(recovered["has_more"], json!(false));
        assert_eq!(recovered["next"], Value::Null);
        let end = search_page(&app, "firstpage", "trending", Some(&cursor)).await.unwrap();
        assert!(page_repos(&end).is_empty());
        assert_eq!(end["has_more"], json!(false));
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
        let first = search_page(&app, "scripted", "trending", Some(cursor)).await;
        let mut displayed = Vec::new();
        match first {
            Ok(page) => {
                displayed = page_repos(&page);
                assert_eq!(page["has_more"], json!(true), "the pending transient hit keeps a cursor: {page}");
                assert_eq!(page["next"].as_str(), Some(cursor));
                // An explicit retry during the outage keeps the pending failure, not a later permanent error.
                let failed = search_page(&app, "scripted", "trending", Some(cursor)).await;
                let failure = failed.expect_err("a transient failure must not be hidden by a later permanent error");
                assert!(transient_probe_error(&failure), "the transient error is preserved: {failure}");
                assert_ne!(error_code(&failure), "card_no_gguf", "a permanent card error must not replace the transient one: {failure}");
            }
            Err(failure) => {
                assert!(transient_probe_error(&failure), "the transient error is preserved: {failure}");
                assert_ne!(error_code(&failure), "card_no_gguf", "a permanent card error must not replace the transient one: {failure}");
            }
        }
        state.lock().unwrap().insert(repos.iter().find(|(_, outcome, _)| *outcome == ScriptedProbeOutcome::Outage503).unwrap().0.to_string(), (ScriptedProbeOutcome::Ok, 0));
        let recovered = search_page(&app, "scripted", "trending", Some(cursor)).await.unwrap();
        displayed.extend(page_repos(&recovered));
        assert_eq!(displayed, expected_after_recovery.iter().map(|r| r.to_string()).collect::<Vec<_>>());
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
        assert_eq!(page_repos(&recovered), vec!["hf/ok0", "hf/outage", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4", "hf/ok5"]);
        assert_eq!(recovered["replace"], json!(true), "the already shown later card is kept in ranked order");
        assert_eq!(recovered["has_more"], json!(false));
        assert_eq!(recovered["next"], Value::Null);
        let end = search_page(&app, "fullpage", "trending", Some(cursor)).await.unwrap();
        assert!(page_repos(&end).is_empty());
        assert_eq!(end["next"], Value::Null);
    }

    #[tokio::test]
    async fn a_persistent_transient_failure_advances_and_recovers_in_ranked_order() {
        let repos = [
            ("hf/ok0", ScriptedProbeOutcome::Ok, 0),
            ("hf/outage", ScriptedProbeOutcome::Outage503, 0),
            ("hf/ok1", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok2", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok3", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok4", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok5", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok6", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok7", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok8", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok9", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok10", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok11", ScriptedProbeOutcome::Ok, 0),
        ];
        let (url, state) = scripted_probe_server(scripted_test_gguf(), &repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        let first = search_page(&app, "persistent", "trending", None).await.expect("a full first page shows usable cards");
        assert_eq!(page_repos(&first), vec!["hf/ok0", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4", "hf/ok5"]);
        let cursor = first["next"].as_str().expect("the pending hit keeps a cursor").to_string();
        // While the early hit stays 503, Load more must still return the next healthy page.
        let second = search_page(&app, "persistent", "trending", Some(&cursor)).await.expect("persistent outage must not block later pages");
        assert_eq!(page_repos(&second), vec!["hf/ok6", "hf/ok7", "hf/ok8", "hf/ok9", "hf/ok10", "hf/ok11"]);
        assert_eq!(second["replace"], Value::Null, "new forward cards append");
        assert_eq!(second["next"], json!(cursor));
        // One explicit retry while still down reports the failure once, never loops by itself.
        let failed = search_page(&app, "persistent", "trending", Some(&cursor)).await;
        assert!(failed.is_err(), "no new cards and a still-down pending hit names the outage");
        recover_outage(&state, "hf/outage").await;
        let recovered = search_page(&app, "persistent", "trending", Some(&cursor)).await.unwrap();
        assert_eq!(recovered["replace"], json!(true), "recovery replaces with the ranked full list");
        assert_eq!(page_repos(&recovered), vec!["hf/ok0", "hf/outage", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4", "hf/ok5", "hf/ok6", "hf/ok7", "hf/ok8", "hf/ok9", "hf/ok10", "hf/ok11"]);
        assert_eq!(recovered["has_more"], json!(false));
        assert_eq!(recovered["next"], Value::Null);
    }

    #[tokio::test]
    async fn a_middle_page_persistent_failure_still_pages_on_and_recovery_keeps_shown_cards() {
        let repos = [
            ("hf/a0", ScriptedProbeOutcome::Ok, 0), ("hf/a1", ScriptedProbeOutcome::Ok, 0),
            ("hf/a2", ScriptedProbeOutcome::Ok, 0), ("hf/a3", ScriptedProbeOutcome::Ok, 0),
            ("hf/a4", ScriptedProbeOutcome::Ok, 0), ("hf/a5", ScriptedProbeOutcome::Ok, 0),
            ("hf/a6", ScriptedProbeOutcome::Ok, 0), ("hf/a7", ScriptedProbeOutcome::Outage503, 0),
            ("hf/a8", ScriptedProbeOutcome::Ok, 0), ("hf/a9", ScriptedProbeOutcome::Ok, 0),
            ("hf/a10", ScriptedProbeOutcome::Ok, 0), ("hf/a11", ScriptedProbeOutcome::Ok, 0),
            ("hf/a12", ScriptedProbeOutcome::Ok, 0), ("hf/a13", ScriptedProbeOutcome::Ok, 0),
            ("hf/a14", ScriptedProbeOutcome::Ok, 0), ("hf/a15", ScriptedProbeOutcome::Ok, 0),
            ("hf/a16", ScriptedProbeOutcome::Ok, 0), ("hf/a17", ScriptedProbeOutcome::Ok, 0),
            ("hf/a18", ScriptedProbeOutcome::Ok, 0),
        ];
        let (url, state) = scripted_probe_server(scripted_test_gguf(), &repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        let p1 = search_page(&app, "middle", "trending", None).await.unwrap();
        assert_eq!(page_repos(&p1), vec!["hf/a0", "hf/a1", "hf/a2", "hf/a3", "hf/a4", "hf/a5"]);
        let cursor = p1["next"].as_str().expect("first page cursor").to_string();
        let p2 = search_page(&app, "middle", "trending", Some(&cursor)).await.unwrap();
        assert_eq!(page_repos(&p2), vec!["hf/a6", "hf/a8", "hf/a9", "hf/a10", "hf/a11", "hf/a12"]);
        assert_eq!(p2["replace"], Value::Null, "the pending hit does not force the forward page to restart");
        assert_eq!(p2["next"], json!(cursor));
        // While a7 stays down, the next page and its healthy cards still load.
        let p3 = search_page(&app, "middle", "trending", Some(&cursor)).await.unwrap();
        assert_eq!(page_repos(&p3), vec!["hf/a13", "hf/a14", "hf/a15", "hf/a16", "hf/a17", "hf/a18"]);
        assert_eq!(p3["next"], json!(cursor));
        let shown_before_recovery: Vec<String> = [&p1, &p2, &p3].iter().flat_map(|p| page_repos(p)).collect();
        assert_eq!(shown_before_recovery.len(), 18);
        assert!(!shown_before_recovery.contains(&"hf/a7".to_string()));
        // No more forward hits: an explicit retry names the outage once instead of looping.
        let failed = search_page(&app, "middle", "trending", Some(&cursor)).await;
        let failure = failed.expect_err("the pending failure is reported when there is nothing new to show");
        assert!(transient_probe_error(&failure), "{failure}");
        recover_outage(&state, "hf/a7").await;
        let recovered = search_page(&app, "middle", "trending", Some(&cursor)).await.unwrap();
        assert_eq!(recovered["replace"], json!(true));
        let mut ranked = vec!["hf/a0", "hf/a1", "hf/a2", "hf/a3", "hf/a4", "hf/a5", "hf/a6", "hf/a7", "hf/a8", "hf/a9", "hf/a10", "hf/a11", "hf/a12", "hf/a13", "hf/a14", "hf/a15", "hf/a16", "hf/a17", "hf/a18"];
        assert_eq!(page_repos(&recovered), ranked.iter().map(|r| r.to_string()).collect::<Vec<_>>());
        // Every earlier card is still present alongside the recovered hit, in original rank order.
        for card in &shown_before_recovery {
            assert!(ranked.contains(&card.as_str()));
        }
        assert_eq!(recovered["has_more"], json!(false));
        assert_eq!(recovered["next"], Value::Null);
        ranked.sort();
        ranked.dedup();
        assert_eq!(ranked.len(), 19);
    }

    #[tokio::test]
    async fn a_persistent_failure_still_reaches_other_sources_and_mixed_failures_recover_ranked() {
        let repos = [
            ("hf/ok0", ScriptedProbeOutcome::Ok, 0),
            ("hf/outage", ScriptedProbeOutcome::Outage503, 0),
            ("hf/bad", ScriptedProbeOutcome::NoGguf, 0),
            ("hf/ok1", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok2", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok3", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok4", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok5", ScriptedProbeOutcome::Ok, 0),
            ("ms/m0", ScriptedProbeOutcome::Ok, 0),
            ("ms/m1", ScriptedProbeOutcome::Ok, 0),
            ("ms/m2", ScriptedProbeOutcome::Ok, 0),
            ("ms/m3", ScriptedProbeOutcome::Ok, 0),
            ("ms/m4", ScriptedProbeOutcome::Ok, 0),
            ("ms/m5", ScriptedProbeOutcome::Ok, 0),
        ];
        let (url, state) = scripted_probe_server(scripted_test_gguf(), &repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        let first = search_page(&app, "sources", "trending", None).await.expect("the healthy HF cards show despite a transient and a permanent failure");
        assert_eq!(page_repos(&first), vec!["hf/ok0", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4", "hf/ok5"]);
        let cursor = first["next"].as_str().expect("pending HF hit keeps cursor").to_string();
        // Still down on HF: the next page reaches ModelScope's healthy cards.
        let second = search_page(&app, "sources", "trending", Some(&cursor)).await.expect("other source stays reachable");
        assert_eq!(page_repos(&second), vec!["ms/m0", "ms/m1", "ms/m2", "ms/m3", "ms/m4", "ms/m5"]);
        assert!(second["cards"].as_array().unwrap().iter().all(|c| c["source"] == json!("modelscope")));
        assert_eq!(second["next"], json!(cursor));
        let failed = search_page(&app, "sources", "trending", Some(&cursor)).await;
        assert!(transient_probe_error(&failed.expect_err("only pending outage remains")), "the pending error is transient");
        recover_outage(&state, "hf/outage").await;
        let recovered = search_page(&app, "sources", "trending", Some(&cursor)).await.unwrap();
        assert_eq!(recovered["replace"], json!(true));
        let expected = vec!["hf/ok0", "hf/outage", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4", "hf/ok5", "ms/m0", "ms/m1", "ms/m2", "ms/m3", "ms/m4", "ms/m5"];
        assert_eq!(page_repos(&recovered), expected.iter().map(|r| r.to_string()).collect::<Vec<_>>());
        assert!(!page_repos(&recovered).contains(&"hf/bad".to_string()), "the permanent failure is never shown");
        assert_eq!(recovered["has_more"], json!(false));
        assert_eq!(recovered["next"], Value::Null);
    }

    #[tokio::test]
    async fn a_pending_hit_that_becomes_permanent_is_consumed_and_ends_without_retry() {
        let repos = [("hf/ok", ScriptedProbeOutcome::Ok, 0), ("hf/flaky", ScriptedProbeOutcome::Outage503, 0)];
        let (url, state) = scripted_probe_server(scripted_test_gguf(), &repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        let first = search_page(&app, "flaky", "trending", None).await.unwrap();
        assert_eq!(page_repos(&first), vec!["hf/ok"]);
        let cursor = first["next"].as_str().expect("pending retry cursor").to_string();
        state.lock().unwrap().insert("hf/flaky".to_string(), (ScriptedProbeOutcome::NoGguf, 0));
        let ended = search_page(&app, "flaky", "trending", Some(&cursor)).await.expect("a permanent failure ends quietly, not with a retry loop");
        assert!(page_repos(&ended).is_empty());
        assert_eq!(ended["has_more"], json!(false));
        assert_eq!(ended["next"], Value::Null);
        let again = search_page(&app, "flaky", "trending", Some(&cursor)).await.unwrap();
        assert!(page_repos(&again).is_empty());
        assert_eq!(again["next"], Value::Null);
    }

    #[tokio::test]
    async fn concurrent_load_more_calls_for_one_cursor_do_not_duplicate_cards() {
        let repos = [
            ("hf/c0", ScriptedProbeOutcome::Ok, 0), ("hf/c1", ScriptedProbeOutcome::Ok, 0),
            ("hf/c2", ScriptedProbeOutcome::Ok, 0), ("hf/c3", ScriptedProbeOutcome::Ok, 0),
            ("hf/c4", ScriptedProbeOutcome::Ok, 0), ("hf/c5", ScriptedProbeOutcome::Ok, 0),
            ("hf/c6", ScriptedProbeOutcome::Ok, 0), ("hf/c7", ScriptedProbeOutcome::Ok, 0),
            ("hf/c8", ScriptedProbeOutcome::Ok, 0), ("hf/c9", ScriptedProbeOutcome::Ok, 0),
            ("hf/c10", ScriptedProbeOutcome::Ok, 0), ("hf/c11", ScriptedProbeOutcome::Ok, 0),
            ("hf/c12", ScriptedProbeOutcome::Ok, 0),
        ];
        let (url, _) = scripted_probe_server(scripted_test_gguf(), &repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        let first = search_page(&app, "clicks", "trending", None).await.unwrap();
        let cursor = first["next"].as_str().expect("cursor").to_string();
        let (a, b) = tokio::join!(
            search_page(&app, "clicks", "trending", Some(&cursor)),
            search_page(&app, "clicks", "trending", Some(&cursor)),
        );
        let a = a.unwrap();
        let b = b.unwrap();
        let mut all = page_repos(&first);
        all.extend(page_repos(&a));
        all.extend(page_repos(&b));
        let mut unique = all.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), all.len(), "the same cursor never delivers a card twice: {all:?}");
        assert_eq!(all.len(), 13, "the repeat call continues forward instead of repeating: {all:?}");
    }

    #[tokio::test]
    async fn stalled_pending_retries_do_not_starve_forward_probes_and_recover_ranked() {
        let repos = [
            ("hf/out0", ScriptedProbeOutcome::Outage503, 0), ("hf/out1", ScriptedProbeOutcome::Outage503, 0),
            ("hf/out2", ScriptedProbeOutcome::Outage503, 0), ("hf/out3", ScriptedProbeOutcome::Outage503, 0),
            ("hf/out4", ScriptedProbeOutcome::Outage503, 0), ("hf/out5", ScriptedProbeOutcome::Outage503, 0),
            ("hf/ok0", ScriptedProbeOutcome::Ok, 0), ("hf/ok1", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok2", ScriptedProbeOutcome::Ok, 0), ("hf/ok3", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok4", ScriptedProbeOutcome::Ok, 0), ("hf/ok5", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok6", ScriptedProbeOutcome::Ok, 0), ("hf/ok7", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok8", ScriptedProbeOutcome::Ok, 0), ("hf/ok9", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok10", ScriptedProbeOutcome::Ok, 0), ("hf/ok11", ScriptedProbeOutcome::Ok, 0),
        ];
        let (url, state) = scripted_probe_server(scripted_test_gguf(), &repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        let first = search_page(&app, "stalled", "trending", None).await.expect("the healthy first page shows despite six 503 hits");
        assert_eq!(page_repos(&first), vec!["hf/ok0", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4", "hf/ok5"]);
        let cursor = first["next"].as_str().expect("six pending hits keep a retry cursor").to_string();
        // All six pending retries now stall beyond the page deadline. They must not take every
        // probe slot: the remaining healthy forward hits still need to be tried and delivered.
        {
            let mut st = state.lock().unwrap();
            for i in 0..6 {
                st.insert(format!("hf/out{i}"), (ScriptedProbeOutcome::Outage503, 5_000));
            }
        }
        let second = search_page_with_budget(&app, "stalled", "trending", Some(&cursor), Duration::from_millis(600))
            .await
            .expect("healthy later hits still load while the pending retries stall");
        assert_eq!(page_repos(&second), vec!["hf/ok6", "hf/ok7", "hf/ok8", "hf/ok9", "hf/ok10", "hf/ok11"]);
        assert_eq!(second["next"].as_str(), Some(cursor.as_str()), "the stalled pending hits stay retryable");
        assert_eq!(second["has_more"], json!(true));
        let session = {
            let recent = app.searches.lock().unwrap();
            recent.iter().find(|s| s.cursor == cursor).cloned().expect("session")
        };
        {
            let st = session.state.lock().await;
            assert_eq!((st.next, st.pending.len(), st.retry_start), (18, 6, 1), "forward advanced and the next click starts with the next pending retry");
        }
        // Last page only has pending retries; when they recover, the displayed list is replaced
        // in ranked order with the earlier and later cards, without duplicates or omissions.
        {
            let mut st = state.lock().unwrap();
            for i in 0..6 {
                st.insert(format!("hf/out{i}"), (ScriptedProbeOutcome::Ok, 0));
            }
        }
        let recovered = search_page_with_budget(&app, "stalled", "trending", Some(&cursor), Duration::from_millis(600)).await.unwrap();
        assert_eq!(recovered["replace"], json!(true));
        let expected = vec![
            "hf/out0", "hf/out1", "hf/out2", "hf/out3", "hf/out4", "hf/out5",
            "hf/ok0", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4", "hf/ok5",
            "hf/ok6", "hf/ok7", "hf/ok8", "hf/ok9", "hf/ok10", "hf/ok11",
        ];
        assert_eq!(page_repos(&recovered), expected.iter().map(|r| r.to_string()).collect::<Vec<_>>());
        assert_eq!(recovered["has_more"], json!(false));
        assert_eq!(recovered["next"], Value::Null);
    }

    #[tokio::test]
    async fn a_pending_retry_can_recover_while_forward_hits_remain_without_duplicates_or_gaps() {
        let repos = [
            ("hf/out0", ScriptedProbeOutcome::Outage503, 0),
            ("hf/ok0", ScriptedProbeOutcome::Ok, 0), ("hf/ok1", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok2", ScriptedProbeOutcome::Ok, 0), ("hf/ok3", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok4", ScriptedProbeOutcome::Ok, 0), ("hf/ok5", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok6", ScriptedProbeOutcome::Ok, 0), ("hf/ok7", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok8", ScriptedProbeOutcome::Ok, 0), ("hf/ok9", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok10", ScriptedProbeOutcome::Ok, 0), ("hf/ok11", ScriptedProbeOutcome::Ok, 0),
        ];
        let (url, state) = scripted_probe_server(scripted_test_gguf(), &repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        let first = search_page(&app, "mixedrecover", "trending", None).await.unwrap();
        assert_eq!(page_repos(&first), vec!["hf/ok0", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4", "hf/ok5"]);
        let cursor = first["next"].as_str().expect("pending cursor").to_string();
        recover_outage(&state, "hf/out0").await;
        let recovered = search_page_with_budget(&app, "mixedrecover", "trending", Some(&cursor), Duration::from_millis(600)).await.unwrap();
        assert_eq!(recovered["replace"], json!(true));
        assert_eq!(
            page_repos(&recovered),
            vec!["hf/out0", "hf/ok0", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4", "hf/ok5", "hf/ok6", "hf/ok7", "hf/ok8", "hf/ok9", "hf/ok10"]
        );
        assert_eq!(recovered["has_more"], json!(true));
        let tail = search_page(&app, "mixedrecover", "trending", Some(&cursor)).await.unwrap();
        assert_eq!(page_repos(&tail), vec!["hf/ok11"]);
        assert_eq!(tail["replace"], Value::Null, "a later forward page appends after the ranked replacement");
        assert_eq!(tail["has_more"], json!(false));
        assert_eq!(tail["next"], Value::Null);
    }

    #[tokio::test]
    async fn forward_hits_left_unattempted_at_the_page_deadline_are_not_lost() {
        let repos = [
            ("hf/out0", ScriptedProbeOutcome::Outage503, 0), ("hf/out1", ScriptedProbeOutcome::Outage503, 0),
            ("hf/out2", ScriptedProbeOutcome::Outage503, 0), ("hf/out3", ScriptedProbeOutcome::Outage503, 0),
            ("hf/out4", ScriptedProbeOutcome::Outage503, 0), ("hf/out5", ScriptedProbeOutcome::Outage503, 0),
            ("hf/ok0", ScriptedProbeOutcome::Ok, 0), ("hf/ok1", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok2", ScriptedProbeOutcome::Ok, 0), ("hf/ok3", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok4", ScriptedProbeOutcome::Ok, 0), ("hf/ok5", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok6", ScriptedProbeOutcome::Ok, 0), ("hf/ok7", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok8", ScriptedProbeOutcome::Ok, 0), ("hf/ok9", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok10", ScriptedProbeOutcome::Ok, 0), ("hf/ok11", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok12", ScriptedProbeOutcome::Ok, 0),
        ];
        let (url, state) = scripted_probe_server(scripted_test_gguf(), &repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        let first = search_page(&app, "deadline", "trending", None).await.unwrap();
        assert_eq!(page_repos(&first), vec!["hf/ok0", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4", "hf/ok5"]);
        let cursor = first["next"].as_str().expect("pending cursor").to_string();
        {
            let mut st = state.lock().unwrap();
            for i in 0..6 {
                st.insert(format!("hf/out{i}"), (ScriptedProbeOutcome::Outage503, 5_000));
            }
            // Six forward hits stall past the overall deadline too; ok12 is the seventh and stays unattempted.
            for i in 6..12 {
                st.insert(format!("hf/ok{i}"), (ScriptedProbeOutcome::Ok, 5_000));
            }
        }
        let stalled = search_page_with_budget(&app, "deadline", "trending", Some(&cursor), Duration::from_millis(600)).await
            .expect_err("stalled probes must name the timeout, not look like an empty success");
        assert_eq!(error_code(&stalled), "hub_timeout", "{stalled}");
        let session = {
            let recent = app.searches.lock().unwrap();
            recent.iter().find(|s| s.cursor == cursor).cloned().expect("session")
        };
        {
            let st = session.state.lock().await;
            assert_eq!(st.next, 18, "only the six attempted forward hits were consumed; ok12 is still next");
            let queued: Vec<usize> = (0..6).chain(12..18).collect();
            assert_eq!(st.pending.iter().copied().collect::<Vec<_>>(), queued, "the stalled pending retries and the six canceled forward probes stay queued");
        }
        // The next click reaches the unattempted healthy hit instead of skipping it.
        let next = search_page_with_budget(&app, "deadline", "trending", Some(&cursor), Duration::from_millis(600)).await.unwrap();
        assert_eq!(page_repos(&next), vec!["hf/ok12"]);
        {
            let st = session.state.lock().await;
            assert_eq!(st.next, 19);
            assert_eq!(st.pending.len(), 12, "the stalled pending retries and canceled forward probes stay queued");
        }
    }

    #[tokio::test]
    async fn pure_forward_probes_canceled_at_the_deadline_recover_in_rank_order() {
        let repos = [
            ("hf/ok0", ScriptedProbeOutcome::Ok, 0), ("hf/ok1", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok2", ScriptedProbeOutcome::Ok, 0), ("hf/ok3", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok4", ScriptedProbeOutcome::Ok, 0), ("hf/ok5", ScriptedProbeOutcome::Ok, 0),
            ("hf/slow6", ScriptedProbeOutcome::Ok, 5_000), ("hf/slow7", ScriptedProbeOutcome::Ok, 5_000),
            ("hf/slow8", ScriptedProbeOutcome::Ok, 5_000), ("hf/slow9", ScriptedProbeOutcome::Ok, 5_000),
            ("hf/slow10", ScriptedProbeOutcome::Ok, 5_000), ("hf/slow11", ScriptedProbeOutcome::Ok, 5_000),
            ("hf/ok12", ScriptedProbeOutcome::Ok, 0),
        ];
        let (url, state) = scripted_probe_server(scripted_test_gguf(), &repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        let first = search_page(&app, "puredeadline", "trending", None).await.unwrap();
        assert_eq!(page_repos(&first), vec!["hf/ok0", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4", "hf/ok5"]);
        let cursor = first["next"].as_str().expect("cursor").to_string();
        // Pure forward-only page: all six started probes are still running at the deadline, so
        // the seventh forward hit stays unattempted. The canceled probes must stay retryable.
        let stalled = search_page_with_budget(&app, "puredeadline", "trending", Some(&cursor), Duration::from_millis(600)).await
            .expect_err("stalled probes must name the timeout, not look like an empty success");
        assert_eq!(error_code(&stalled), "hub_timeout", "{stalled}");
        let session = {
            let recent = app.searches.lock().unwrap();
            recent.iter().find(|s| s.cursor == cursor).cloned().expect("session")
        };
        {
            let st = session.state.lock().await;
            assert_eq!(st.next, 12, "the unstarted seventh forward hit is still next");
            assert_eq!(st.pending.iter().copied().collect::<Vec<_>>(), (6..12).collect::<Vec<_>>(), "started-but-unfinished forward probes stay retryable");
            assert_eq!(st.delivered.keys().copied().collect::<Vec<_>>(), (0..6).collect::<Vec<_>>());
        }
        // Recover only rank 7. The next click is still blocked by stalled rank 6 for its retry
        // window, then reaches the unstarted healthy rank 12.
        recover_outage(&state, "hf/slow7").await;
        let next = search_page_with_budget(&app, "puredeadline", "trending", Some(&cursor), Duration::from_millis(600)).await.unwrap();
        assert_eq!(page_repos(&next), vec!["hf/ok12"]);
        assert_eq!(next["replace"], Value::Null);
        // The click after that retries the recovered rank 7 and must replace the displayed list so
        // it appears at its original rank before already-shown rank 12, without duplicates.
        let recovered = search_page_with_budget(&app, "puredeadline", "trending", Some(&cursor), Duration::from_millis(600)).await.unwrap();
        assert_eq!(recovered["replace"], json!(true));
        assert_eq!(
            page_repos(&recovered),
            vec!["hf/ok0", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4", "hf/ok5", "hf/slow7", "hf/ok12"]
        );
        // Recover the rest: the full ranked list returns with no duplicate or missing hit.
        for name in ["hf/slow6", "hf/slow8", "hf/slow9", "hf/slow10", "hf/slow11"] {
            recover_outage(&state, name).await;
        }
        let mut complete = search_page_with_budget(&app, "puredeadline", "trending", Some(&cursor), Duration::from_millis(1_000)).await.unwrap();
        while complete["next"].is_string() {
            complete = search_page_with_budget(&app, "puredeadline", "trending", Some(&cursor), Duration::from_millis(1_000)).await.unwrap();
        }
        assert_eq!(complete["replace"], json!(true));
        let expected: Vec<String> = repos.iter().map(|(name, _, _)| name.to_string()).collect();
        assert_eq!(page_repos(&complete), expected);
        assert_eq!(complete["has_more"], json!(false));
        assert_eq!(complete["next"], Value::Null);
    }

    #[tokio::test]
    async fn pure_forward_deadline_pending_excludes_success_and_permanent_failure() {
        let repos = [
            ("hf/ok0", ScriptedProbeOutcome::Ok, 0), ("hf/ok1", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok2", ScriptedProbeOutcome::Ok, 0), ("hf/ok3", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok4", ScriptedProbeOutcome::Ok, 0), ("hf/ok5", ScriptedProbeOutcome::Ok, 0),
            ("hf/good6", ScriptedProbeOutcome::Ok, 0), ("hf/bad7", ScriptedProbeOutcome::NoGguf, 0),
            ("hf/slow8", ScriptedProbeOutcome::Ok, 5_000), ("hf/slow9", ScriptedProbeOutcome::Ok, 5_000),
            ("hf/slow10", ScriptedProbeOutcome::Ok, 5_000), ("hf/slow11", ScriptedProbeOutcome::Ok, 5_000),
            ("hf/slow12", ScriptedProbeOutcome::Ok, 5_000), ("hf/good13", ScriptedProbeOutcome::Ok, 0),
        ];
        let (url, state) = scripted_probe_server(scripted_test_gguf(), &repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        let first = search_page(&app, "puresuccess", "trending", None).await.unwrap();
        let cursor = first["next"].as_str().expect("cursor").to_string();
        let stalled = search_page_with_budget(&app, "puresuccess", "trending", Some(&cursor), Duration::from_millis(600)).await.unwrap();
        assert_eq!(page_repos(&stalled), vec!["hf/good6"], "the completed success is delivered once");
        let session = {
            let recent = app.searches.lock().unwrap();
            recent.iter().find(|s| s.cursor == cursor).cloned().expect("session")
        };
        {
            let st = session.state.lock().await;
            assert_eq!(st.next, 13, "the unattempted healthy tail remains next");
            assert_eq!(st.pending.iter().copied().collect::<Vec<_>>(), vec![8, 9, 10, 11, 12], "only unfinished forward probes are pending");
            assert_eq!(st.delivered.keys().copied().collect::<Vec<_>>(), (0..7).collect::<Vec<_>>());
        }
        for name in ["hf/slow8", "hf/slow9", "hf/slow10", "hf/slow11", "hf/slow12"] {
            recover_outage(&state, name).await;
        }
        let rest = search_page_with_budget(&app, "puresuccess", "trending", Some(&cursor), Duration::from_millis(1_000)).await.unwrap();
        assert_eq!(
            page_repos(&rest),
            vec!["hf/slow8", "hf/slow9", "hf/slow10", "hf/slow11", "hf/slow12", "hf/good13"]
        );
        assert_eq!(rest["has_more"], json!(false));
        assert_eq!(rest["next"], Value::Null);
        let shown: Vec<String> = page_repos(&first).into_iter().chain(page_repos(&stalled)).chain(page_repos(&rest)).collect();
        assert_eq!(
            shown,
            vec!["hf/ok0", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4", "hf/ok5", "hf/good6", "hf/slow8", "hf/slow9", "hf/slow10", "hf/slow11", "hf/slow12", "hf/good13"]
        );
    }

    #[tokio::test]
    async fn mixed_lane_probes_canceled_at_the_deadline_recover_in_rank_order() {
        let repos = [
            ("hf/out0", ScriptedProbeOutcome::Outage503, 0),
            ("hf/ok0", ScriptedProbeOutcome::Ok, 0), ("hf/ok1", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok2", ScriptedProbeOutcome::Ok, 0), ("hf/ok3", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok4", ScriptedProbeOutcome::Ok, 0), ("hf/ok5", ScriptedProbeOutcome::Ok, 0),
            ("hf/slow6", ScriptedProbeOutcome::Ok, 5_000), ("hf/slow7", ScriptedProbeOutcome::Ok, 5_000),
            ("hf/slow8", ScriptedProbeOutcome::Ok, 5_000), ("hf/slow9", ScriptedProbeOutcome::Ok, 5_000),
            ("hf/slow10", ScriptedProbeOutcome::Ok, 5_000), ("hf/slow11", ScriptedProbeOutcome::Ok, 5_000),
            ("hf/ok12", ScriptedProbeOutcome::Ok, 0),
        ];
        let (url, state) = scripted_probe_server(scripted_test_gguf(), &repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        let first = search_page(&app, "mixeddeadline", "trending", None).await.unwrap();
        assert_eq!(page_repos(&first), vec!["hf/ok0", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4", "hf/ok5"]);
        let cursor = first["next"].as_str().expect("pending cursor").to_string();
        state.lock().unwrap().insert("hf/out0".to_string(), (ScriptedProbeOutcome::Outage503, 5_000));
        // Mixed page: a stalled pending retry and six forward probes; the seventh forward hit
        // stays unattempted. Both lanes time out without results.
        let stalled = search_page_with_budget(&app, "mixeddeadline", "trending", Some(&cursor), Duration::from_millis(600)).await
            .expect_err("stalled probes must name the timeout, not look like an empty success");
        assert_eq!(error_code(&stalled), "hub_timeout", "{stalled}");
        let session = {
            let recent = app.searches.lock().unwrap();
            recent.iter().find(|s| s.cursor == cursor).cloned().expect("session")
        };
        {
            let st = session.state.lock().await;
            assert_eq!(st.next, 13, "the unstarted seventh forward hit is still next");
            assert_eq!(st.pending.iter().copied().collect::<Vec<_>>(), vec![0, 7, 8, 9, 10, 11, 12]);
            assert_eq!(st.delivered.keys().copied().collect::<Vec<_>>(), (1..7).collect::<Vec<_>>());
        }
        // Recover rank 7 only: the partial first page replaces its displayed list so the
        // recovered rank sits in original order before the unstarted seventh hit.
        recover_outage(&state, "hf/slow6").await;
        let next = search_page_with_budget(&app, "mixeddeadline", "trending", Some(&cursor), Duration::from_millis(600)).await.unwrap();
        assert_eq!(page_repos(&next), vec!["hf/ok0", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4", "hf/ok5", "hf/slow6", "hf/ok12"]);
        assert_eq!(next["replace"], json!(true));
        {
            let st = session.state.lock().await;
            assert_eq!(st.next, 14);
            assert_eq!(st.pending.iter().copied().collect::<Vec<_>>(), vec![0, 8, 9, 10, 11, 12]);
        }
        // Recovering the early rank 0 later must replace the list in original ranked order.
        for name in ["hf/out0", "hf/slow7", "hf/slow8", "hf/slow9", "hf/slow10", "hf/slow11"] {
            recover_outage(&state, name).await;
        }
        let complete = search_page_with_budget(&app, "mixeddeadline", "trending", Some(&cursor), Duration::from_millis(1_000)).await.unwrap();
        assert_eq!(complete["replace"], json!(true));
        let expected: Vec<String> = repos.iter().map(|(name, _, _)| name.to_string()).collect();
        assert_eq!(page_repos(&complete), expected);
        assert_eq!(complete["has_more"], json!(false));
        assert_eq!(complete["next"], Value::Null);
    }

    #[tokio::test]
    async fn mixed_lane_deadline_pending_excludes_success_and_permanent_failure() {
        let repos = [
            ("hf/out0", ScriptedProbeOutcome::Outage503, 0),
            ("hf/ok0", ScriptedProbeOutcome::Ok, 0), ("hf/ok1", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok2", ScriptedProbeOutcome::Ok, 0), ("hf/ok3", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok4", ScriptedProbeOutcome::Ok, 0), ("hf/ok5", ScriptedProbeOutcome::Ok, 0),
            ("hf/good6", ScriptedProbeOutcome::Ok, 0), ("hf/bad7", ScriptedProbeOutcome::NoGguf, 0),
            ("hf/tail9", ScriptedProbeOutcome::Ok, 5_000), ("hf/tail10", ScriptedProbeOutcome::Ok, 5_000),
            ("hf/tail11", ScriptedProbeOutcome::Ok, 5_000), ("hf/tail12", ScriptedProbeOutcome::Ok, 5_000),
        ];
        let (url, state) = scripted_probe_server(scripted_test_gguf(), &repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        let first = search_page(&app, "mixedsuccess", "trending", None).await.unwrap();
        let cursor = first["next"].as_str().expect("pending cursor").to_string();
        let stalled = search_page_with_budget(&app, "mixedsuccess", "trending", Some(&cursor), Duration::from_millis(600)).await.unwrap();
        assert_eq!(page_repos(&stalled), vec!["hf/good6"], "the completed success is delivered once");
        let session = {
            let recent = app.searches.lock().unwrap();
            recent.iter().find(|s| s.cursor == cursor).cloned().expect("session")
        };
        {
            let st = session.state.lock().await;
            assert_eq!(st.next, 13);
            assert_eq!(st.pending.iter().copied().collect::<Vec<_>>(), vec![0, 9, 10, 11, 12]);
            assert_eq!(st.delivered.keys().copied().collect::<Vec<_>>(), (1..8).collect::<Vec<_>>());
        }
        for name in ["hf/out0", "hf/tail9", "hf/tail10", "hf/tail11", "hf/tail12"] {
            recover_outage(&state, name).await;
        }
        let recovered = search_page_with_budget(&app, "mixedsuccess", "trending", Some(&cursor), Duration::from_millis(1_000)).await.unwrap();
        assert_eq!(recovered["replace"], json!(true));
        assert_eq!(
            page_repos(&recovered),
            vec!["hf/out0", "hf/ok0", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4", "hf/ok5", "hf/good6", "hf/tail9", "hf/tail10", "hf/tail11", "hf/tail12"]
        );
        assert_eq!(recovered["has_more"], json!(false));
        assert_eq!(recovered["next"], Value::Null);
    }

    #[tokio::test]
    async fn pending_only_continuation_timed_out_at_the_page_deadline_is_a_timeout_error_and_stays_retryable() {
        let repos = [
            ("hf/out0", ScriptedProbeOutcome::Outage503, 0), ("hf/out1", ScriptedProbeOutcome::Outage503, 0),
            ("hf/out2", ScriptedProbeOutcome::Outage503, 0), ("hf/ok0", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok1", ScriptedProbeOutcome::Ok, 0), ("hf/ok2", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok3", ScriptedProbeOutcome::Ok, 0), ("hf/ok4", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok5", ScriptedProbeOutcome::Ok, 0),
        ];
        let (url, state) = scripted_probe_server(scripted_test_gguf(), &repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        let first = search_page(&app, "pendingtimeout", "trending", None).await.expect("the healthy first page shows despite three 503 hits");
        assert_eq!(page_repos(&first), vec!["hf/ok0", "hf/ok1", "hf/ok2", "hf/ok3", "hf/ok4", "hf/ok5"]);
        let cursor = first["next"].as_str().expect("pending cursor").to_string();
        {
            let mut st = state.lock().unwrap();
            for i in 0..3 {
                st.insert(format!("hf/out{i}"), (ScriptedProbeOutcome::Outage503, 5_000));
            }
        }
        // Pending-only page: every outstanding retry stalls past the page deadline. It must name a
        // localized timeout instead of returning an empty success, and keep the same cursor/queue.
        for _ in 0..2 {
            let failed = search_page_with_budget(&app, "pendingtimeout", "trending", Some(&cursor), Duration::from_millis(600)).await
                .expect_err("a pending-only retry that hits the page deadline must be reported");
            assert_eq!(error_code(&failed), "hub_timeout", "{failed}");
            assert!(transient_probe_error(&failed), "the timeout is retryable: {failed}");
            let session = {
                let recent = app.searches.lock().unwrap();
                recent.iter().find(|s| s.cursor == cursor).cloned().expect("session")
            };
            let st = session.state.lock().await;
            assert_eq!(st.next, repos.len());
            assert_eq!(st.pending.iter().copied().collect::<Vec<_>>(), vec![0, 1, 2], "every stalled retry stays queued");
            assert_eq!(st.delivered.len(), 6, "already shown cards are kept");
        }
        // Recovery with the same cursor replaces the displayed list in original ranked order and ends.
        {
            let mut st = state.lock().unwrap();
            for i in 0..3 {
                st.insert(format!("hf/out{i}"), (ScriptedProbeOutcome::Ok, 0));
            }
        }
        let recovered = search_page_with_budget(&app, "pendingtimeout", "trending", Some(&cursor), Duration::from_millis(1_000)).await.unwrap();
        assert_eq!(recovered["replace"], json!(true));
        let expected: Vec<String> = repos.iter().map(|(name, _, _)| name.to_string()).collect();
        assert_eq!(page_repos(&recovered), expected);
        assert_eq!(recovered["has_more"], json!(false));
        assert_eq!(recovered["next"], Value::Null);
    }

    #[tokio::test]
    async fn deleted_modelscope_hit_is_consumed_so_pagination_backfills_and_ends_without_retrying_it() {
        let repos = [
            ("hf/ok0", ScriptedProbeOutcome::Ok, 0), ("hf/ok1", ScriptedProbeOutcome::Ok, 0),
            ("hf/ok2", ScriptedProbeOutcome::Ok, 0), ("hf/ok3", ScriptedProbeOutcome::Ok, 0),
            ("ms/gone", ScriptedProbeOutcome::Missing404, 0),
            ("ms/m1", ScriptedProbeOutcome::Ok, 0), ("ms/m2", ScriptedProbeOutcome::Ok, 0),
            ("ms/m3", ScriptedProbeOutcome::Ok, 0), ("ms/m4", ScriptedProbeOutcome::Ok, 0),
            ("ms/m5", ScriptedProbeOutcome::Ok, 0),
        ];
        let (url, _state, files_requests) = scripted_probe_server_counted(scripted_test_gguf(), &repos).await;
        let dir = tempfile::tempdir().unwrap();
        let app = scripted_search_app(dir.path(), &url);
        let first = search_page(&app, "deletedms", "trending", None).await.expect("the deleted ModelScope hit must not fail or block the page");
        assert_eq!(page_repos(&first), vec!["hf/ok0", "hf/ok1", "hf/ok2", "hf/ok3", "ms/m1", "ms/m2"], "the missing hit is backfilled by the next healthy hit");
        assert_eq!(first["has_more"], json!(true));
        assert_eq!(files_requests.lock().unwrap().get("ms/gone").copied(), Some(1), "the missing hit is probed once");
        let cursor = first["next"].as_str().expect("cursor").to_string();
        let second = search_page(&app, "deletedms", "trending", Some(&cursor)).await.expect("the deleted hit is not queued for retry");
        assert_eq!(page_repos(&second), vec!["ms/m3", "ms/m4", "ms/m5"]);
        assert_eq!(second["has_more"], json!(false), "the list ends after the usable results instead of retrying the deleted repository");
        assert_eq!(second["next"], Value::Null);
        let end = search_page(&app, "deletedms", "trending", Some(&cursor)).await.unwrap();
        assert!(page_repos(&end).is_empty());
        assert_eq!(end["has_more"], json!(false));
        assert_eq!(end["next"], Value::Null);
        assert_eq!(files_requests.lock().unwrap().get("ms/gone").copied(), Some(1), "later pages and the quiet end never retry the deleted repository");
        let all: Vec<String> = page_repos(&first).into_iter().chain(page_repos(&second)).collect();
        assert!(!all.iter().any(|repo| repo == "ms/gone"));
        assert_eq!(all, vec!["hf/ok0", "hf/ok1", "hf/ok2", "hf/ok3", "ms/m1", "ms/m2", "ms/m3", "ms/m4", "ms/m5"]);
    }

}
