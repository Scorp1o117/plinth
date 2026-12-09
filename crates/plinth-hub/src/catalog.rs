//! Catalog snapshot: metadata of the top trending / most-downloaded GGUF repositories, made by this crate's
//! own probe (headers only), plus starter picks per VRAM tier chosen by the estimator.
//!
//! The snapshot ships with the app (offline) and is refreshed online. It holds metadata only: shape,
//! weight structure and the list of variants (name, size, shards). Plans for any PC are computed from it
//! by [`Catalog::starters`] without any network access.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::client::HfClient;
use crate::compat::{LlamaCppBuild, ModelKind};
use crate::discovery::{self, ModelHit};
use crate::error::Result;
use crate::estimate::{Estimator, Hardware, KvLayer, KvType, ModelShape, Offload, WeightProfile};
use crate::probe::{probe, PlanSummary, ProbeOptions, ProbeReport, ReadDepth, RepoKind};

pub const CATALOG_SCHEMA: u32 = 1;

/// The VRAM tiers of the starter picks, with the system RAM assumed for each.
pub const TIERS: [(u32, u32); 6] = [(4, 16), (6, 16), (8, 16), (12, 32), (16, 32), (24, 64)];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactShape {
    pub arch: String,
    pub n_layer: u32,
    pub n_embd: u64,
    pub n_head: u64,
    pub n_vocab: Option<u64>,
    /// Widest feed-forward activation per token (0 = unknown; older catalogs have none).
    #[serde(default)]
    pub n_ff: u64,
    pub context_train: Option<u64>,
    /// Run-length encoded layers: `(kv elements per token, sliding window, number of layers)`.
    pub kv_runs: Vec<(u64, Option<u64>, u32)>,
    pub state_bytes: u64,
    pub n_expert: u32,
    pub n_expert_used: u32,
}

impl CompactShape {
    pub fn from_shape(s: &ModelShape) -> CompactShape {
        let mut runs: Vec<(u64, Option<u64>, u32)> = Vec::new();
        for l in &s.kv {
            match runs.last_mut() {
                Some(r) if r.0 == l.elems && r.1 == l.window => r.2 += 1,
                _ => runs.push((l.elems, l.window, 1)),
            }
        }
        CompactShape {
            arch: s.arch.clone(),
            n_layer: s.n_layer,
            n_embd: s.n_embd,
            n_head: s.n_head,
            n_vocab: s.n_vocab,
            n_ff: s.n_ff,
            context_train: s.context_train,
            kv_runs: runs,
            state_bytes: s.state_bytes,
            n_expert: s.n_expert,
            n_expert_used: s.n_expert_used,
        }
    }

    pub fn to_shape(&self) -> ModelShape {
        let kv = self
            .kv_runs
            .iter()
            .flat_map(|(e, w, n)| std::iter::repeat_n(KvLayer { elems: *e, window: *w }, *n as usize))
            .collect();
        ModelShape {
            arch: self.arch.clone(),
            source: "catalog",
            n_layer: self.n_layer,
            n_embd: self.n_embd,
            n_head: self.n_head,
            n_vocab: self.n_vocab,
            n_ff: self.n_ff,
            context_train: self.context_train,
            kv,
            state_bytes: self.state_bytes,
            n_expert: self.n_expert,
            n_expert_used: self.n_expert_used,
            notes: vec![],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactProfile {
    pub total: u64,
    pub ram_only: u64,
    pub nonlayer_gpu: u64,
    pub dense_per_layer: u64,
    pub expert_per_layer: u64,
}

impl CompactProfile {
    pub fn from_profile(p: &WeightProfile) -> CompactProfile {
        let n = p.layer_dense.len().max(1) as u64;
        CompactProfile {
            total: p.total,
            ram_only: p.ram_only,
            nonlayer_gpu: p.nonlayer_gpu,
            dense_per_layer: p.layer_dense.iter().sum::<u64>() / n,
            expert_per_layer: p.layer_expert.iter().sum::<u64>() / n,
        }
    }

    pub fn to_profile(&self, n_layer: u32, new_total: u64) -> WeightProfile {
        let n = n_layer as usize;
        let base = WeightProfile {
            total: self.total,
            ram_only: self.ram_only,
            nonlayer_gpu: self.nonlayer_gpu,
            layer_dense: vec![self.dense_per_layer; n],
            layer_expert: vec![self.expert_per_layer; n],
            basis: crate::estimate::ProfileBasis::Synthetic,
        };
        base.scaled_to(new_total)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatVariant {
    pub id: String,
    pub quant: Option<String>,
    pub bytes: u64,
    pub shards: u32,
    pub bpw: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogEntry {
    pub repo: String,
    pub base_model: Option<String>,
    pub downloads: u64,
    pub likes: u64,
    pub trending_score: Option<f64>,
    pub pipeline_tag: Option<String>,
    pub architecture: String,
    pub kind: ModelKind,
    pub name: Option<String>,
    pub size_label: Option<String>,
    pub parameters: u64,
    pub layers: u64,
    pub context_length: Option<u64>,
    pub experts: Option<u64>,
    pub multimodal: bool,
    /// llama.cpp (pinned build) can load the architecture.
    pub llama_cpp_supported: bool,
    pub shape: CompactShape,
    pub profile: CompactProfile,
    /// Bytes of the variant the profile was measured on.
    pub profile_variant: String,
    pub variants: Vec<CatVariant>,
    /// Bytes of response bodies this repository cost to probe (exact when the catalog was made with `--concurrency 1`).
    #[serde(default)]
    pub bytes_read: u64,
    #[serde(default)]
    pub requests: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StarterPick {
    pub repo: String,
    pub variant: String,
    pub quant: Option<String>,
    pub parameters: u64,
    pub bytes: u64,
    pub plan: PlanSummary,
    /// Estimator's first sentence about it, in plain words.
    pub why: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TierStarters {
    pub vram_gib: u32,
    pub ram_gib: u32,
    pub picks: Vec<StarterPick>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogStats {
    pub repos_listed: usize,
    pub repos_probed: usize,
    pub repos_failed: usize,
    pub bytes_read: u64,
    pub requests: u64,
    pub failed_attempts: u64,
    /// How the headers were read (`quick` stops before the tokenizer tables).
    #[serde(default)]
    pub depth: ReadDepth,
    /// How many repositories each of the two lists (trending, most downloaded) contributes. `repos_listed` is the number of
    /// distinct repositories in both together; every one of them has an entry or a failure record.
    #[serde(default)]
    pub top_per_list: usize,
    /// The read limit this run was given, in bytes (0 in a catalog made before the limit existed).
    #[serde(default)]
    pub max_bytes: u64,
    /// True when the limit was reached: the repositories not yet probed then were not read, and each has a failure record that says so.
    #[serde(default)]
    pub stopped_by_budget: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Failure {
    pub repo: String,
    pub error: String,
    /// Bytes read for this repository before it was rejected (0 when the probe itself failed; only known for reports).
    #[serde(default)]
    pub bytes_read: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Catalog {
    pub schema: u32,
    pub label: String,
    pub generated_unix: u64,
    pub generated_date: String,
    pub llama_cpp_tag: String,
    pub trending: Vec<String>,
    pub top_downloads: Vec<String>,
    pub stats: CatalogStats,
    pub starters: Vec<TierStarters>,
    pub entries: Vec<CatalogEntry>,
    pub failures: Vec<Failure>,
}

/// Which repositories of the two lists have a result, and which have none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coverage {
    /// Distinct repositories in the trending list and the downloads list together.
    pub listed: usize,
    pub with_entry: usize,
    /// Listed repositories that have a failure or skip record (with its reason).
    pub failed: usize,
    /// Listed repositories with neither: a complete snapshot has none.
    pub missing: Vec<String>,
}

impl Catalog {
    /// Checks the snapshot against its own two lists: every listed repository must have an entry or a failure record.
    pub fn coverage(&self) -> Coverage {
        let mut seen = HashSet::new();
        let listed: Vec<&String> = self.trending.iter().chain(self.top_downloads.iter()).filter(|r| seen.insert(r.as_str())).collect();
        let entries: HashSet<&str> = self.entries.iter().map(|e| e.repo.as_str()).collect();
        let failed: HashSet<&str> = self.failures.iter().map(|f| f.repo.as_str()).collect();
        let mut c = Coverage { listed: listed.len(), with_entry: 0, failed: 0, missing: vec![] };
        for r in listed {
            if entries.contains(r.as_str()) {
                c.with_entry += 1;
            } else if failed.contains(r.as_str()) {
                c.failed += 1;
            } else {
                c.missing.push(r.clone());
            }
        }
        c
    }
}

fn civil_date(unix: u64) -> String {
    // days since 1970-01-01 -> y-m-d (Howard Hinnant's algorithm)
    let z = (unix / 86400) as i64 + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}", if m <= 2 { y + 1 } else { y }, m, d)
}

/// Why a probed repository has no catalog entry, in one plain sentence (stored as the failure's reason).
pub fn skip_reason(r: &ProbeReport) -> String {
    match r.kind {
        RepoKind::Gguf => match &r.model {
            Some(m) if m.kind != ModelKind::Chat => format!("a GGUF repository, but not a chat language model (kind {:?}, architecture {}); skipped", m.kind, m.architecture),
            Some(m) => format!("a GGUF repository whose header gave no usable memory shape (architecture {}); skipped", m.architecture),
            None => {
                // the probe judged the file: an audio or encoder architecture, a companion table, an incomplete split
                let why = r.compat.iter().find_map(|c| match &c.verdict {
                    crate::compat::Verdict::Unsupported { reason, .. } | crate::compat::Verdict::NeedsConversion { reason } => Some(reason.clone()),
                    _ => None,
                });
                match why {
                    Some(w) => format!("a GGUF repository that llama.cpp does not run as a chat model: {w} Skipped."),
                    None => "a GGUF repository with no readable model header; skipped".into(),
                }
            }
        },
        RepoKind::Safetensors => "Safetensors weights only, no GGUF file; skipped".into(),
        RepoKind::PickleOnly => "only pickled .bin weights, no GGUF file; skipped".into(),
        RepoKind::Diffusers => "a diffusers (image model) repository, no GGUF file; skipped".into(),
        RepoKind::NativePacks => "Strata native packs without GGUF files (not read by llama.cpp); skipped".into(),
        RepoKind::NoWeights => "no weight files in the repository; skipped".into(),
    }
}

pub fn entry_from_report(hit: Option<&ModelHit>, r: &ProbeReport) -> Option<CatalogEntry> {
    if !matches!(r.kind, RepoKind::Gguf) {
        return None;
    }
    let m = r.model.as_ref()?;
    let shape = r.shape.as_ref()?;
    let profile = r.profile.as_ref()?;
    let build = LlamaCppBuild::pinned();
    let variants = r
        .variants
        .iter()
        .filter(|v| v.complete && v.bits_per_weight.map(|b| plausible_size(v.total_bytes, m.parameters, b)).unwrap_or(true))
        .take(40)
        .map(|v| CatVariant { id: v.id.clone(), quant: v.quant.clone(), bytes: v.total_bytes, shards: v.shards, bpw: v.bits_per_weight })
        .collect();
    Some(CatalogEntry {
        repo: r.repo.clone(),
        base_model: hit.and_then(|h| h.base_model.clone()).or_else(|| r.info.base_models.first().cloned()),
        downloads: hit.map(|h| h.downloads).or(r.info.downloads).unwrap_or(0),
        likes: hit.map(|h| h.likes).or(r.info.likes).unwrap_or(0),
        trending_score: hit.and_then(|h| h.trending_score),
        pipeline_tag: r.info.pipeline_tag.clone(),
        architecture: m.architecture.clone(),
        kind: m.kind,
        name: m.name.clone(),
        size_label: m.size_label.clone(),
        parameters: m.parameters,
        layers: m.layers,
        context_length: m.context_length,
        experts: m.experts,
        multimodal: m.multimodal_projector,
        llama_cpp_supported: build.supports(&m.architecture),
        shape: CompactShape::from_shape(shape),
        profile: CompactProfile::from_profile(profile),
        profile_variant: r.header.as_ref().map(|h| h.file.clone()).unwrap_or_default(),
        variants,
        bytes_read: r.usage.bytes_read,
        requests: r.usage.requests,
    })
}

impl Catalog {
    pub fn from_json(b: &[u8]) -> Result<Catalog> {
        serde_json::from_slice(b).map_err(|e| crate::error::HubError::Input(format!("catalog.json: {e}")))
    }

    /// Starter picks for a PC: for each entry the best variant by the estimator, then the best models.
    /// Entries must be chat models that the pinned llama.cpp loads. Variants below 3.5 bits per weight are
    /// skipped (quality drops too far for a first model).
    pub fn starters(&self, hw: &Hardware, n: usize) -> Vec<StarterPick> {
        struct Cand {
            class: u8,
            params: u64,
            downloads: u64,
            quality: i64,
            base: String,
            pick: StarterPick,
        }
        let mut cands: Vec<Cand> = Vec::new();
        for e in &self.entries {
            if !e.llama_cpp_supported || e.kind != ModelKind::Chat || e.profile.total == 0 {
                continue;
            }
            let shape = e.shape.to_shape();
            let mut best: Option<Cand> = None;
            for v in &e.variants {
                let bpw = v.bpw.unwrap_or(0.0);
                if bpw < 3.5 || bpw > 9.0 || !plausible_size(v.bytes, e.parameters, bpw) {
                    continue;
                }
                let w = e.profile.to_profile(e.shape.n_layer, v.bytes);
                let rec = Estimator::new(&shape, &w, hw).recommend();
                let p = &rec.plan;
                if !p.fits || p.tight {
                    continue;
                }
                let class = match p.offload {
                    Offload::FullGpu if p.context >= 8192 => 0,
                    Offload::FullGpu => 1,
                    Offload::CpuMoe { .. } if p.context >= 8192 => 2,
                    Offload::CpuMoe { .. } => 3,
                    _ => continue, // partial layer offload and CPU-only are not starter material
                };
                let quality = -((bpw.min(6.0) * 100.0) as i64);
                let c = Cand {
                    class,
                    params: e.parameters,
                    downloads: e.downloads,
                    quality,
                    base: e.base_model.clone().unwrap_or_else(|| e.repo.clone()),
                    pick: StarterPick {
                        repo: e.repo.clone(),
                        variant: v.id.clone(),
                        quant: v.quant.clone(),
                        parameters: e.parameters,
                        bytes: v.bytes,
                        plan: PlanSummary::from(p),
                        why: p.reasons.get(1).cloned().unwrap_or_default(),
                    },
                };
                if best.as_ref().map(|b| (c.class, c.quality) < (b.class, b.quality)).unwrap_or(true) {
                    best = Some(c);
                }
            }
            cands.extend(best);
        }
        cands.sort_by(|a, b| (a.class, std::cmp::Reverse(a.params), std::cmp::Reverse(a.downloads), a.quality).cmp(&(b.class, std::cmp::Reverse(b.params), std::cmp::Reverse(b.downloads), b.quality)));
        let mut seen: HashSet<String> = HashSet::new();
        cands.into_iter().filter(|c| seen.insert(c.base.clone())).take(n).map(|c| c.pick).collect()
    }

    pub fn tier_starters(&self, n: usize) -> Vec<TierStarters> {
        TIERS
            .iter()
            .map(|(v, r)| {
                let mut hw = Hardware::new(*v as f64, *r as f64);
                hw.compute_capability = Some((8, 9));
                TierStarters { vram_gib: *v, ram_gib: *r, picks: self.starters(&hw, n) }
            })
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct CatalogOptions {
    /// How many repositories to take from each of the two lists (trending, most downloaded). The two top lists overlap, so
    /// the number probed is between `top` and `2 * top`; every one of them ends up with an entry or a failure record.
    pub top: usize,
    /// Stop reading once this many response bytes have been used. Repositories not probed by then get a failure record that
    /// says so (`stopped_by_budget`). [`DEFAULT_MAX_BYTES`] unless the caller has a reason.
    pub max_bytes: u64,
    pub concurrency: usize,
    pub kv: KvType,
    /// `Quick` (early stop, the default of the CLI) or `Full` (every tokenizer table and tensor info).
    pub depth: ReadDepth,
    /// The PLE table names a native Strata tree may carry, lower-case; passed to every probe (see
    /// [`ProbeOptions::ple_files`]). The engine side owns the names.
    pub ple_files: Vec<String>,
}

/// The most response bytes a catalog run may read (a quick read of one repository costs about 68 KB, so this is about
/// 3000 repositories' worth of headers: a loose limit, raised from 50 MB because a busy day of the trending list can reach
/// that). A run that hits it still records every repository it did not read, so nothing disappears silently.
pub const DEFAULT_MAX_BYTES: u64 = 200_000_000;

/// A file far smaller than its quantisation label allows is not the whole model (a draft head, a vision tower or a
/// stub that sits next to the real files).
pub fn plausible_size(bytes: u64, parameters: u64, nominal_bpw: f64) -> bool {
    if parameters == 0 {
        return true;
    }
    let actual = bytes as f64 * 8.0 / parameters as f64;
    actual >= 0.9 && actual >= 0.5 * nominal_bpw
}

/// Merge two ranked lists alternately, each repository once, until `n` entries (or both lists are used up).
fn merge_alternating(a: &[ModelHit], b: &[ModelHit], n: usize) -> Vec<ModelHit> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while out.len() < n && (i < a.len() || j < b.len()) {
        for (list, idx) in [(a, &mut i), (b, &mut j)] {
            while *idx < list.len() {
                let h = &list[*idx];
                *idx += 1;
                if seen.insert(h.id.clone()) {
                    out.push(h.clone());
                    break;
                }
            }
            if out.len() >= n {
                break;
            }
        }
    }
    out
}

/// Probe the top `opts.top` trending and the top `opts.top` most-downloaded GGUF repositories (headers only) and build the
/// catalog. The two lists are taken whole and merged without duplicates. Every repository in them ends up with an entry or a
/// failure record that says why it has none (not a GGUF language model, the probe failed, the read limit was reached), so
/// the snapshot never silently covers fewer repositories than its two lists name.
pub async fn generate(client: &HfClient, opts: &CatalogOptions) -> Result<Catalog> {
    let u0 = client.usage();
    let want = opts.top.max(1);
    let (tr, dl) = tokio::join!(discovery::trending_gguf(client, want), discovery::top_downloads_gguf(client, want));
    let (mut tr, mut dl) = (tr?, dl?);
    tr.truncate(want);
    dl.truncate(want);
    let listed = merge_alternating(&tr, &dl, tr.len() + dl.len());
    let sem = Arc::new(Semaphore::new(opts.concurrency.max(1)));
    let budget_hit = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut set = JoinSet::new();
    for (rank, hit) in listed.iter().cloned().enumerate() {
        let (c, sem, kv, depth) = (client.clone(), sem.clone(), opts.kv, opts.depth);
        let ple_files = opts.ple_files.clone();
        let (max_bytes, hit_flag) = (opts.max_bytes, budget_hit.clone());
        set.spawn(async move {
            let _p = sem.acquire().await.expect("semaphore open");
            if c.usage().since(u0).bytes_read >= max_bytes {
                hit_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                let why = format!("not read: the run had already used its limit of {} MB of response data", max_bytes / 1_000_000);
                return (rank, hit, Err(why));
            }
            let mut hw = Hardware::new(16.0, 32.0);
            hw.compute_capability = Some((8, 9));
            let mut po = ProbeOptions::new(hw);
            po.kv = kv;
            po.discover_quantized = false;
            po.max_extra_shards = 8;
            po.depth = depth;
            po.ple_files = ple_files.clone();
            let r = probe(&c, &hit.id, "main", &po).await;
            (rank, hit, Ok(r))
        });
    }
    // `Err(reason)` = not read at all; `Ok(result)` = the probe ran.
    let mut results: Vec<(usize, ModelHit, std::result::Result<Result<ProbeReport>, String>)> = Vec::new();
    while let Some(j) = set.join_next().await {
        if let Ok(x) = j {
            results.push(x);
        }
    }
    results.sort_by_key(|(rank, _, _)| *rank);
    let mut entries = Vec::new();
    let mut failures = Vec::new();
    let mut probed = 0usize;
    for (_, hit, r) in &results {
        match r {
            Ok(r) => {
                probed += 1;
                match r {
                    Ok(rep) => match entry_from_report(Some(hit), rep) {
                        Some(e) => entries.push(e),
                        None => failures.push(Failure { repo: hit.id.clone(), error: skip_reason(rep), bytes_read: rep.usage.bytes_read }),
                    },
                    Err(e) => failures.push(Failure { repo: hit.id.clone(), error: e.to_string(), bytes_read: 0 }),
                }
            }
            Err(why) => failures.push(Failure { repo: hit.id.clone(), error: why.clone(), bytes_read: 0 }),
        }
    }
    // A probe task that ended abnormally still owes its repository a record.
    let done: HashSet<&str> = results.iter().map(|(_, h, _)| h.id.as_str()).collect();
    for hit in &listed {
        if !done.contains(hit.id.as_str()) {
            failures.push(Failure { repo: hit.id.clone(), error: "the probe task ended without a result".into(), bytes_read: 0 });
        }
    }
    let usage = client.usage().since(u0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut cat = Catalog {
        schema: CATALOG_SCHEMA,
        label: "Metadata snapshot made from file headers only. Memory figures derived from it are estimates.".into(),
        generated_unix: now,
        generated_date: civil_date(now),
        llama_cpp_tag: LlamaCppBuild::pinned().tag.clone(),
        trending: tr.iter().map(|h| h.id.clone()).collect(),
        top_downloads: dl.iter().map(|h| h.id.clone()).collect(),
        stats: CatalogStats {
            repos_listed: listed.len(),
            repos_probed: probed,
            repos_failed: failures.len(),
            bytes_read: usage.bytes_read,
            requests: usage.requests,
            failed_attempts: usage.failed_attempts,
            depth: opts.depth,
            top_per_list: want,
            max_bytes: opts.max_bytes,
            stopped_by_budget: budget_hit.load(std::sync::atomic::Ordering::SeqCst),
        },
        starters: vec![],
        entries,
        failures,
    };
    cat.starters = cat.tier_starters(3);
    Ok(cat)
}

/// Group entries by base model (for a browse UI).
pub fn by_base_model(c: &Catalog) -> BTreeMap<String, Vec<&CatalogEntry>> {
    let mut m: BTreeMap<String, Vec<&CatalogEntry>> = BTreeMap::new();
    for e in &c.entries {
        m.entry(e.base_model.clone().unwrap_or_else(|| e.repo.clone())).or_default().push(e);
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stubs_next_to_real_files_are_not_plausible_variants() {
        // 26B parameters in 0.4 GiB labelled Q8_0 is not the model
        assert!(!plausible_size(400 << 20, 26_000_000_000, 8.5));
        // a real Q4_K_M of a 9B model
        assert!(plausible_size(5_500_000_000, 9_000_000_000, 4.9));
        // a ternary model stays acceptable
        assert!(plausible_size(5_993_834_848, 26_895_998_464, 1.6));
        assert!(plausible_size(123, 0, 4.0));
    }

    fn entry(repo: &str, params: u64, layers: u32, dense: u64, expert: u64, bytes: &[(&str, u64, f64)], experts: u32) -> CatalogEntry {
        let shape = ModelShape {
            arch: "llama".into(),
            source: "test",
            n_layer: layers,
            n_embd: 4096,
            n_head: 32,
            n_vocab: Some(128_000),
            n_ff: 14336,
            context_train: Some(131072),
            kv: vec![KvLayer { elems: 2 * 8 * 128, window: None }; layers as usize],
            state_bytes: 0,
            n_expert: experts,
            n_expert_used: 2,
            notes: vec![],
        };
        let total = bytes[0].1;
        CatalogEntry {
            repo: repo.into(),
            base_model: Some(format!("base/{repo}")),
            downloads: 10,
            likes: 1,
            trending_score: None,
            pipeline_tag: None,
            architecture: "llama".into(),
            kind: ModelKind::Chat,
            name: None,
            size_label: None,
            parameters: params,
            layers: layers as u64,
            context_length: Some(131072),
            experts: None,
            multimodal: false,
            llama_cpp_supported: true,
            shape: CompactShape::from_shape(&shape),
            profile: CompactProfile { total, ram_only: total / 30, nonlayer_gpu: total / 30, dense_per_layer: dense, expert_per_layer: expert },
            profile_variant: "x".into(),
            bytes_read: 0,
            requests: 0,
            variants: bytes.iter().map(|(q, b, bpw)| CatVariant { id: q.to_string(), quant: Some(q.to_string()), bytes: *b, shards: 1, bpw: Some(*bpw) }).collect(),
        }
    }

    fn cat(entries: Vec<CatalogEntry>) -> Catalog {
        Catalog {
            schema: 1,
            label: String::new(),
            generated_unix: 0,
            generated_date: civil_date(0),
            llama_cpp_tag: "b".into(),
            trending: vec![],
            top_downloads: vec![],
            stats: CatalogStats { repos_listed: 0, repos_probed: 0, repos_failed: 0, bytes_read: 0, requests: 0, failed_attempts: 0, depth: ReadDepth::Full, top_per_list: 0, max_bytes: 0, stopped_by_budget: false },
            starters: vec![],
            entries,
            failures: vec![],
        }
    }

    #[test]
    fn dates() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(1_796_515_200), "2026-12-06");
        assert_eq!(civil_date(951_782_400), "2000-02-29");
    }

    #[test]
    fn shape_round_trips_through_runs() {
        let mut kv = vec![KvLayer { elems: 10, window: None }; 3];
        kv.push(KvLayer { elems: 10, window: Some(512) });
        kv.push(KvLayer { elems: 0, window: None });
        let s = ModelShape { arch: "a".into(), source: "t", n_layer: 5, n_embd: 1, n_head: 1, n_vocab: None, n_ff: 0, context_train: None, kv, state_bytes: 7, n_expert: 0, n_expert_used: 0, notes: vec![] };
        let c = CompactShape::from_shape(&s);
        assert_eq!(c.kv_runs.len(), 3);
        let back = c.to_shape();
        assert_eq!(back.kv, s.kv);
        assert_eq!(back.state_bytes, 7);
    }

    #[test]
    fn starters_prefer_the_biggest_model_that_fits_each_tier() {
        // 8B-class: 4.9 GB at Q4_K_M, 8.5 GB at Q8; 32B-class: 19 GB at Q4_K_M; 1B: 0.8 GB
        let g = 1_000_000_000u64;
        let e8 = entry("small8b", 8 * g, 32, 140_000_000, 0, &[("Q4_K_M", 49 * g / 10, 4.89), ("Q8_0", 85 * g / 10, 8.5), ("Q2_K", 3 * g, 2.96)], 0);
        let e32 = entry("big32b", 32 * g, 64, 290_000_000, 0, &[("Q4_K_M", 19 * g, 4.89)], 0);
        let e1 = entry("tiny1b", g, 16, 45_000_000, 0, &[("Q4_K_M", 8 * g / 10, 4.89), ("Q8_0", 14 * g / 10, 8.5)], 0);
        let c = cat(vec![e8, e32, e1]);
        let mut hw = Hardware::new(24.0, 64.0);
        hw.compute_capability = Some((8, 9));
        let p = c.starters(&hw, 3);
        assert_eq!(p[0].repo, "big32b", "24 GB holds the 19 GB model fully: {p:?}");
        assert!(p[0].plan.context >= 8192);
        let mut hw = Hardware::new(8.0, 16.0);
        hw.compute_capability = Some((8, 9));
        let p = c.starters(&hw, 3);
        assert_eq!(p[0].repo, "small8b");
        // the Q2_K file is below the quality floor, and quality is capped, so Q8_0 or Q4 is chosen, not Q2_K
        assert_ne!(p[0].quant.as_deref(), Some("Q2_K"));
        assert!(p.iter().all(|x| x.repo != "big32b"), "the 32B model has no full-GPU plan on 8 GB");
        // 4 GB: only the 1B fits
        let p = c.starters(&Hardware::new(4.0, 16.0), 3);
        assert_eq!(p[0].repo, "tiny1b");
    }

    #[test]
    fn coverage_names_every_listed_repository_that_has_no_result() {
        let mut c = cat(vec![entry("a", 1, 2, 3, 0, &[("Q4_K_M", 4, 4.9)], 0), entry("b", 1, 2, 3, 0, &[("Q4_K_M", 4, 4.9)], 0)]);
        c.trending = vec!["a".into(), "x".into(), "y".into()];
        c.top_downloads = vec!["b".into(), "a".into(), "z".into()];
        c.failures = vec![Failure { repo: "x".into(), error: "no".into(), bytes_read: 0 }];
        let cov = c.coverage();
        // a, x, y, b, z: "a" is in both lists and counts once
        assert_eq!((cov.listed, cov.with_entry, cov.failed), (5, 2, 1));
        assert_eq!(cov.missing, vec!["y".to_string(), "z".to_string()]);
        c.failures.push(Failure { repo: "y".into(), error: "no".into(), bytes_read: 0 });
        c.failures.push(Failure { repo: "z".into(), error: "no".into(), bytes_read: 0 });
        assert!(c.coverage().missing.is_empty());
    }

    #[test]
    fn alternating_merge_dedupes() {
        let mk = |id: &str| ModelHit { id: id.into(), downloads: 0, likes: 0, trending_score: None, pipeline_tag: None, library_name: None, created_at: None, is_gguf: true, base_model: None, relation: None, quant_tags: vec![] };
        let a = vec![mk("a"), mk("b"), mk("c")];
        let b = vec![mk("b"), mk("d"), mk("a")];
        let m = merge_alternating(&a, &b, 4);
        assert_eq!(m.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(), vec!["a", "b", "c", "d"]);
        // asked for every repository of both lists: each one exactly once (the old cut at 4 would have lost none here, but at 3 it loses "d")
        let all = merge_alternating(&a, &b, a.len() + b.len());
        assert_eq!(all.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(), vec!["a", "b", "c", "d"]);
    }
}
