//! Fixtures and a small estimator for the mock backend.
//!
//! The shapes (`ModelCard`, `Verdict`, `QuantFile`, `ProbeReport`) mirror what `plinth-hub` will return.
//! The numbers come from the same formula ADR 0002 describes (weights = file bytes, KV cache =
//! 2 * layers * ctx * kv_heads * head_dim * 2 bytes, plus a fixed compute overhead), applied to
//! illustrative model data. Nothing here has been fetched from Hugging Face.

use plinth_core::msg::{Code, Coded};
use serde::Serialize;
use serde_json::Value;

pub const FIXTURE_TAG: &str = "b6421";

#[derive(Clone, Copy)]
pub struct Hw {
    pub vram_gb: f64,
    pub ram_free_gb: f64,
}

struct Model {
    repo: &'static str,
    params_b: f64,
    arch: &'static str,
    layers: u32,
    kv_heads: u32,
    head_dim: u32,
    ctx_train: u32,
    moe: Option<(u32, u32)>,
    quants: &'static [&'static str],
    downloads: u64,
    likes: u32,
    task: &'static str,
    summary: &'static str,
    supported: bool,
    verified: bool,
    engines: &'static [&'static str],
}

const Q: &[&str] = &["Q8_0", "Q6_K", "Q5_K_M", "Q4_K_M", "Q3_K_M", "Q2_K"];
const Q_SMALL: &[&str] = &["Q8_0", "Q4_K_M"];

const MODELS: &[Model] = &[
    Model { repo: "Qwen/Qwen2.5-0.5B-Instruct-GGUF", params_b: 0.49, arch: "qwen2", layers: 24, kv_heads: 2, head_dim: 64, ctx_train: 32768, moe: None, quants: Q_SMALL, downloads: 1_840_000, likes: 96, task: "text", summary: "qwen25_05b", supported: true, verified: false, engines: &["llama_cpp"] },
    Model { repo: "bartowski/Llama-3.2-3B-Instruct-GGUF", params_b: 3.21, arch: "llama", layers: 28, kv_heads: 8, head_dim: 128, ctx_train: 131072, moe: None, quants: Q, downloads: 2_960_000, likes: 214, task: "text", summary: "llama32_3b", supported: true, verified: false, engines: &["llama_cpp"] },
    Model { repo: "unsloth/gemma-3-4b-it-GGUF", params_b: 3.88, arch: "gemma3", layers: 34, kv_heads: 4, head_dim: 256, ctx_train: 131072, moe: None, quants: Q, downloads: 1_120_000, likes: 188, task: "text_vision", summary: "gemma3_4b", supported: true, verified: false, engines: &["llama_cpp"] },
    Model { repo: "Qwen/Qwen2.5-7B-Instruct-GGUF", params_b: 7.62, arch: "qwen2", layers: 28, kv_heads: 4, head_dim: 128, ctx_train: 32768, moe: None, quants: Q, downloads: 3_410_000, likes: 402, task: "text", summary: "qwen25_7b", supported: true, verified: false, engines: &["llama_cpp"] },
    Model { repo: "bartowski/Qwen2.5-Coder-14B-Instruct-GGUF", params_b: 14.77, arch: "qwen2", layers: 48, kv_heads: 8, head_dim: 128, ctx_train: 32768, moe: None, quants: Q, downloads: 920_000, likes: 151, task: "text", summary: "coder_14b", supported: true, verified: false, engines: &["llama_cpp"] },
    Model { repo: "ggml-org/gpt-oss-20b-GGUF", params_b: 20.9, arch: "gpt-oss", layers: 24, kv_heads: 8, head_dim: 64, ctx_train: 131072, moe: Some((32, 4)), quants: &["MXFP4"], downloads: 1_530_000, likes: 320, task: "text", summary: "gptoss_20b", supported: true, verified: false, engines: &["llama_cpp"] },
    Model { repo: "bartowski/Mistral-Small-3.2-24B-Instruct-2506-GGUF", params_b: 23.6, arch: "mistral3", layers: 40, kv_heads: 8, head_dim: 128, ctx_train: 131072, moe: None, quants: Q, downloads: 640_000, likes: 118, task: "text", summary: "mistral_24b", supported: true, verified: false, engines: &["llama_cpp"] },
    Model { repo: "unsloth/Qwen3-30B-A3B-GGUF", params_b: 30.5, arch: "qwen3moe", layers: 48, kv_heads: 4, head_dim: 128, ctx_train: 40960, moe: Some((128, 8)), quants: Q, downloads: 870_000, likes: 260, task: "text", summary: "qwen3_30b", supported: true, verified: false, engines: &["llama_cpp"] },
    // Best first on the demo's RTX 50 for a plain GGUF (PolyStrata reads the files in place, Basalt converts them first), llama.cpp last
    // ([`plinth_engines::recommend`]; the mock catalog has no per-card order).
    Model { repo: "SC117/Qwen4-35B-A3B-abliterated", params_b: 35.2, arch: "qwen4moe", layers: 48, kv_heads: 4, head_dim: 128, ctx_train: 262144, moe: Some((128, 8)), quants: &["Q4_K_M", "Q3_K_M", "q4-lite"], downloads: 12_400, likes: 38, task: "text", summary: "qwen4_35b", supported: true, verified: true, engines: &["polystrata", "strata", "basalt", "llama_cpp"] },
    Model { repo: "bartowski/Llama-3.3-70B-Instruct-GGUF", params_b: 70.6, arch: "llama", layers: 80, kv_heads: 8, head_dim: 128, ctx_train: 131072, moe: None, quants: Q, downloads: 780_000, likes: 190, task: "text", summary: "llama33_70b", supported: true, verified: false, engines: &["llama_cpp"] },
    Model { repo: "demo/ExoticArch-8B-GGUF", params_b: 8.0, arch: "exoticarch", layers: 32, kv_heads: 8, head_dim: 128, ctx_train: 32768, moe: None, quants: Q_SMALL, downloads: 4_300, likes: 6, task: "text", summary: "exotic_8b", supported: false, verified: false, engines: &[] },
];

fn bits(q: &str) -> f64 {
    match q {
        "Q8_0" => 8.5,
        "Q6_K" => 6.56,
        "Q5_K_M" => 5.69,
        "Q4_K_M" => 4.89,
        "Q3_K_M" => 3.91,
        "Q2_K" => 2.96,
        "MXFP4" => 4.25,
        "q4-lite" => 3.5,
        _ => 5.0,
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Verdict {
    pub level: &'static str, // smooth | slow | insufficient | unsupported
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level_label: Option<&'static str>,
    pub reason: Value,
    pub vram_gb: f64,
    pub ram_gb: f64,
    pub disk_gb: f64,
    pub ctx: u32,
    pub engine: String,
    pub engine_note: Value,
    pub verified: bool,
    pub estimate: bool,
    pub gpu_layers: Option<u32>,
    pub total_layers: u32,
    pub cpu_moe: bool,
    /// The model's RAM share is above 85 % of the free RAM: a label ("may be slow while the system makes room"), not a
    /// verdict. The weights are mapped from the file and the engine pages them (audit row 30).
    pub ram_tight: bool,
}

#[derive(Clone, Serialize)]
pub struct QuantFile {
    pub name: String,
    pub quant: String,
    pub size_gb: f64,
    pub split: u32,
    pub recommended: bool,
    pub verdict: Verdict,
}

#[derive(Clone, Serialize)]
pub struct ModelCard {
    pub repo: String,
    pub name: String,
    pub author: String,
    pub params_b: f64,
    pub arch: String,
    pub task: String,
    pub summary: Value,
    pub downloads: u64,
    pub likes: u32,
    pub verified: bool,
    pub engines: Vec<String>,
    pub files: Vec<QuantFile>,
    pub recommended: usize,
    pub verdict: Verdict,
    pub moe: bool,
}

#[derive(Clone, Serialize)]
pub struct ProbeFile {
    pub name: String,
    pub size_bytes: u64,
    pub lfs_sha256_prefix: String,
}

#[derive(Clone, Serialize)]
pub struct ProbeReport {
    pub repo: String,
    pub revision: String,
    pub endpoint: String,
    pub took_ms: u64,
    pub files: Vec<ProbeFile>,
    pub arch: String,
    pub layers: u32,
    pub kv_heads: u32,
    pub head_dim: u32,
    pub ctx_train: u32,
    pub experts: Option<(u32, u32)>,
    pub chat_template: bool,
    pub header_bytes_read: u64,
    pub weights_downloaded_bytes: u64,
    pub supported: bool,
    pub support_source: Value,
}

fn judge(m: &Model, size_gb: f64, quant: &str, hw: Hw) -> Verdict {
    let total_layers = m.layers;
    let mk = |level: &'static str, reason: Value| Verdict {
        level,
        level_label: None,
        reason,
        vram_gb: 0.0,
        ram_gb: 0.0,
        disk_gb: size_gb,
        ctx: 8192,
        engine: m.engines.first().copied().unwrap_or("").to_string(),
        engine_note: Value::Null,
        verified: false,
        estimate: true,
        gpu_layers: None,
        total_layers,
        cpu_moe: false,
        ram_tight: false,
    };
    if !m.supported {
        let mut v = mk("unsupported", Coded::new(Code::VerdictArchUnsupported).with("arch", m.arch).with("tag", FIXTURE_TAG).to_json());
        v.engine = String::new();
        return v;
    }
    let kv = |ctx: u32| 2.0 * m.layers as f64 * ctx as f64 * m.kv_heads as f64 * m.head_dim as f64 * 2.0 / 1e9;
    let usable = (hw.vram_gb - 1.0).max(0.0);
    let overhead = 0.9;
    let need = size_gb + kv(8192) + overhead;

    // The SC117 pack that Strata runs natively: measured, not estimated.
    if m.verified && quant == "q4-lite" {
        let mut v = mk("smooth", Coded::new(Code::LocalVerdictNative).with("engine", "Strata").to_json());
        v.level_label = Some("verified");
        v.vram_gb = 12.3;
        v.ram_gb = 21.4;
        v.ctx = 32768;
        v.engine = "strata".into();
        v.engine_note = Coded::new(Code::LocalEngineVerified).to_json();
        v.verified = true;
        v.estimate = false;
        return v;
    }

    if need <= usable {
        let extra = kv(32768) - kv(8192);
        let (ctx, k) = if m.ctx_train >= 32768 && usable - need > extra { (32768, kv(32768)) } else { (8192, kv(8192)) };
        let mut v = mk("smooth", Coded::new(Code::VerdictFullGpu).to_json());
        v.vram_gb = size_gb + k + overhead;
        v.ram_gb = 1.5;
        v.ctx = ctx;
        v.engine_note = Coded::new(Code::VerdictEngineEstimated).with("tag", FIXTURE_TAG).to_json();
        v.verified = m.verified;
        return v;
    }
    if let Some(_) = m.moe {
        let gpu_part = size_gb * 0.18 + kv(8192) + overhead;
        let ram_part = size_gb * 0.82 + 1.0;
        if gpu_part <= usable && ram_part <= hw.ram_free_gb {
            let mut v = mk("slow", Coded::new(Code::VerdictMoe).with("cpu_moe_layers", m.layers).with("total_layers", m.layers).to_json());
            v.vram_gb = gpu_part;
            v.ram_gb = ram_part;
            v.cpu_moe = true;
            // above 85 % of the free RAM the card says so, but a model that fits at all is offered: the engine decides (row 30)
            v.ram_tight = ram_part > hw.ram_free_gb * 0.85;
            v.engine_note = Coded::new(Code::VerdictEngineEstimated).with("tag", FIXTURE_TAG).to_json();
            return v;
        }
    } else {
        let budget = usable - kv(8192) - overhead;
        if budget > 1.0 {
            let frac = (budget / size_gb).clamp(0.0, 1.0);
            let ram_part = size_gb * (1.0 - frac) + 1.0;
            if ram_part <= hw.ram_free_gb {
                let gl = (m.layers as f64 * frac).floor() as u32;
                let mut v = mk("slow", Coded::new(Code::VerdictPartial).with("gpu_layers", gl).with("total_layers", m.layers).to_json());
                v.ram_tight = ram_part > hw.ram_free_gb * 0.85;
                v.vram_gb = size_gb * frac + kv(8192) + overhead;
                v.ram_gb = ram_part;
                v.gpu_layers = Some((m.layers as f64 * frac).floor() as u32);
                v.engine_note = Coded::new(Code::VerdictEngineEstimated).with("tag", FIXTURE_TAG).to_json();
                return v;
            }
        }
    }
    // The RAM figure shown is the model's own size (the whole model has to live somewhere), not a fixed 1.5 GiB floor: the
    // RAM part is a label, and only the video memory decides this verdict.
    let mut v = mk("insufficient", Coded::new(Code::VerdictNotFit).with("vram", (need * 1073741824.0) as u64).with("ram", (size_gb * 1073741824.0) as u64).with("have_vram", (hw.vram_gb * 1073741824.0) as u64).with("have_ram", (hw.ram_free_gb * 1073741824.0) as u64).to_json());
    v.vram_gb = need;
    v
}

fn file_name(repo: &str, quant: &str, part: Option<(u32, u32)>) -> String {
    let base = repo.rsplit('/').next().unwrap_or(repo).trim_end_matches("-GGUF").to_string();
    match part {
        Some((i, n)) => format!("{base}-{quant}-{i:05}-of-{n:05}.gguf"),
        None => format!("{base}-{quant}.gguf"),
    }
}

fn card(m: &Model, hw: Hw) -> ModelCard {
    let mut files: Vec<QuantFile> = m
        .quants
        .iter()
        .map(|q| {
            let size = ((m.params_b * bits(q) / 8.0) * 100.0).round() / 100.0;
            let split = if size > 30.0 { (size / 12.0).ceil() as u32 } else if m.verified && size > 14.0 { 3 } else { 1 };
            QuantFile {
                name: file_name(m.repo, q, if split > 1 { Some((1, split)) } else { None }),
                quant: q.to_string(),
                size_gb: size,
                split,
                recommended: false,
                verdict: judge(m, size, q, hw),
            }
        })
        .collect();
    // Recommended: the best-quality file that runs smoothly; otherwise the smallest that runs at all.
    let rank = |l: &str| match l { "smooth" => 0, "slow" => 1, "insufficient" => 2, _ => 3 };
    let mut best = files.len() - 1;
    let mut best_rank = 9;
    for (i, f) in files.iter().enumerate() {
        let r = rank(f.verdict.level);
        if r < best_rank || (r == best_rank && r == 0 && f.size_gb > files[best].size_gb && f.quant != "q4-lite") {
            best = i;
            best_rank = r;
        }
    }
    if best_rank == 0 && m.verified {
        if let Some(i) = files.iter().position(|f| f.quant == "q4-lite") {
            best = i;
        }
    }
    files[best].recommended = true;
    let verdict = files[best].verdict.clone();
    ModelCard {
        repo: m.repo.into(),
        name: m.repo.rsplit('/').next().unwrap().trim_end_matches("-GGUF").into(),
        author: m.repo.split('/').next().unwrap().into(),
        params_b: m.params_b,
        arch: m.arch.into(),
        task: m.task.into(),
        summary: Coded::new(Code::DemoSummary).with("id", m.summary).to_json(),
        downloads: m.downloads,
        likes: m.likes,
        verified: m.verified,
        engines: m.engines.iter().map(|s| s.to_string()).collect(),
        files,
        recommended: best,
        verdict,
        moe: m.moe.is_some(),
    }
}

pub fn all_cards(hw: Hw) -> Vec<ModelCard> {
    MODELS.iter().map(|m| card(m, hw)).collect()
}

pub fn card_for(repo: &str, hw: Hw) -> Option<ModelCard> {
    MODELS.iter().find(|m| m.repo.eq_ignore_ascii_case(repo)).map(|m| card(m, hw))
}

/// Accepts `owner/name`, a full huggingface.co / hf-mirror.com URL, or free text.
pub fn parse_repo(q: &str) -> Option<String> {
    let q = q.trim().trim_end_matches('/');
    let stripped = q
        .strip_prefix("https://huggingface.co/")
        .or_else(|| q.strip_prefix("https://hf-mirror.com/"))
        .or_else(|| q.strip_prefix("http://huggingface.co/"))
        .or_else(|| q.strip_prefix("huggingface.co/"))
        .or_else(|| q.strip_prefix("hf-mirror.com/"))
        .unwrap_or(q);
    let parts: Vec<&str> = stripped.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() >= 2 && !stripped.contains(' ') {
        Some(format!("{}/{}", parts[0], parts[1]))
    } else {
        None
    }
}

pub fn search(query: &str, sort: &str, hw: Hw) -> Vec<ModelCard> {
    let q = query.trim().to_lowercase();
    let mut v: Vec<ModelCard> = all_cards(hw)
        .into_iter()
        .filter(|c| q.is_empty() || c.repo.to_lowercase().contains(&q) || c.name.to_lowercase().contains(&q))
        .collect();
    if sort == "downloads" {
        v.sort_by(|a, b| b.downloads.cmp(&a.downloads));
    }
    v
}

pub fn probe(repo: &str, hw: Hw) -> Option<ProbeReport> {
    let m = MODELS.iter().find(|m| m.repo.eq_ignore_ascii_case(repo))?;
    let c = card(m, hw);
    let files = c
        .files
        .iter()
        .map(|f| ProbeFile { name: f.name.clone(), size_bytes: (f.size_gb * 1e9) as u64, lfs_sha256_prefix: format!("{:016x}", (f.size_gb * 1e6) as u64 * 2654435761) })
        .collect();
    Some(ProbeReport {
        repo: m.repo.into(),
        revision: "main".into(),
        endpoint: "hf-mirror.com".into(),
        took_ms: 640,
        files,
        arch: m.arch.into(),
        layers: m.layers,
        kv_heads: m.kv_heads,
        head_dim: m.head_dim,
        ctx_train: m.ctx_train,
        experts: m.moe,
        chat_template: true,
        header_bytes_read: 1_048_576 * 2,
        weights_downloaded_bytes: 0,
        supported: m.supported,
        support_source: Coded::new(Code::ProbeSupportSource).with("tag", FIXTURE_TAG).with("count", 120).to_json(),
    })
}

pub fn tier_label(vram_gb: f64) -> (&'static str, f64) {
    match vram_gb {
        v if v < 5.0 => ("entry", 4.0),
        v if v < 10.0 => ("mid", 8.0),
        v if v < 14.0 => ("good", 12.0),
        v if v < 20.0 => ("high", 16.0),
        _ => ("top", 24.0),
    }
}

/// Three starter picks for a VRAM tier: the quickest, a balanced one and the strongest that still runs smoothly.
pub fn starters(tier_vram_gb: f64, ram_free_gb: f64) -> Vec<(&'static str, ModelCard)> {
    let hw = Hw { vram_gb: tier_vram_gb, ram_free_gb };
    let mut ok: Vec<ModelCard> = all_cards(hw).into_iter().filter(|c| c.verdict.level == "smooth" && c.engines.first().is_some()).collect();
    ok.sort_by(|a, b| a.params_b.partial_cmp(&b.params_b).unwrap());
    let mut out = vec![];
    if ok.is_empty() {
        return out;
    }
    out.push(("try", ok.first().unwrap().clone()));
    if ok.len() > 2 {
        out.push(("daily", ok[ok.len() / 2].clone()));
    }
    if ok.len() > 1 {
        out.push(("strongest", ok.last().unwrap().clone()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_whose_ram_share_is_between_85_percent_and_all_of_the_free_ram_is_offered_with_a_label() {
        // audit row 30: 85 % of the free RAM used to turn the card's verdict into "insufficient". It is a label now: a model
        // whose RAM part fits the free RAM at all is offered (the weights are mapped and the engine pages them), and the
        // 85 % line only raises ram_tight.
        let moe = MODELS.iter().find(|m| m.moe.is_some()).unwrap();
        // a 20 GB model file: its RAM share is 0.82 * 20 + 1 = 17.4 GB, between 0.85 * 18 = 15.3 and the 18 GB that are free
        let v = judge(moe, 20.0, "Q4_K_M", Hw { vram_gb: 8.0, ram_free_gb: 18.0 });
        assert_eq!(v.level, "slow", "{v:?}");
        assert!(v.ram_tight, "the label says the RAM share is high: {v:?}");
        assert!(v.ram_gb > 15.3 && v.ram_gb <= 18.0, "{}", v.ram_gb);
        // beyond the free RAM it is still not "insufficient" unless the video memory is: 12 GB free is below the share
        let v = judge(moe, 20.0, "Q4_K_M", Hw { vram_gb: 8.0, ram_free_gb: 12.0 });
        assert_eq!(v.level, "insufficient", "{v:?}");
        // the 1.5 GiB figure is no longer what the refusal quotes: it quotes the model's own size
        assert_eq!(v.reason["params"]["ram"], (20.0 * 1073741824.0) as u64, "{v:?}");
    }
}
