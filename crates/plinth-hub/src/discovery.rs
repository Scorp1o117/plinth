//! Finding models: GGUF repositories that quantise a given model, and trending / most-downloaded GGUF lists.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use crate::client::HfClient;
use crate::error::Result;
use crate::util::pct_encode;

/// A repository as the search API lists it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ModelHit {
    pub id: String,
    pub downloads: u64,
    pub likes: u64,
    pub trending_score: Option<f64>,
    pub pipeline_tag: Option<String>,
    pub library_name: Option<String>,
    pub created_at: Option<String>,
    pub is_gguf: bool,
    /// `base_model:quantized:X` / `finetune:X` / plain `base_model:X`, in that order of preference.
    pub base_model: Option<String>,
    /// How the base model relates to this repo: `quantized`, `finetune`, `adapter`, `merge` or `base`.
    pub relation: Option<String>,
    /// Short quantisation hints from tags (`8-bit`, `mxfp4`, `awq`, `gptq`, `gguf` ...).
    pub quant_tags: Vec<String>,
}

pub fn parse_hit(v: &Value) -> Option<ModelHit> {
    let id = v.get("id").or_else(|| v.get("modelId")).and_then(Value::as_str)?.to_string();
    let tags: Vec<&str> = v.get("tags").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let mut base: Option<(String, String)> = None;
    for pref in ["quantized", "finetune", "merge", "adapter"] {
        let key = format!("base_model:{pref}:");
        if let Some(t) = tags.iter().find_map(|t| t.strip_prefix(key.as_str())) {
            base = Some((t.to_string(), pref.to_string()));
            break;
        }
    }
    if base.is_none() {
        if let Some(t) = tags.iter().find_map(|t| t.strip_prefix("base_model:").filter(|r| !r.contains(':'))) {
            base = Some((t.to_string(), "base".into()));
        }
    }
    let quant_tags = tags
        .iter()
        .filter(|t| matches!(**t, "gguf" | "awq" | "gptq" | "mlx" | "8-bit" | "4-bit" | "mxfp4" | "fp8" | "bitsandbytes" | "exl2" | "exl3" | "nvfp4" | "compressed-tensors" | "onnx"))
        .map(|t| t.to_string())
        .collect();
    Some(ModelHit {
        id,
        downloads: v.get("downloads").and_then(Value::as_u64).unwrap_or(0),
        likes: v.get("likes").and_then(Value::as_u64).unwrap_or(0),
        trending_score: v.get("trendingScore").and_then(Value::as_f64),
        pipeline_tag: v.get("pipeline_tag").and_then(Value::as_str).map(str::to_string),
        library_name: v.get("library_name").and_then(Value::as_str).map(str::to_string),
        created_at: v.get("createdAt").and_then(Value::as_str).map(str::to_string),
        is_gguf: tags.contains(&"gguf") || v.get("library_name").and_then(Value::as_str) == Some("gguf"),
        relation: base.as_ref().map(|b| b.1.clone()),
        base_model: base.map(|b| b.0),
        quant_tags,
    })
}

async fn list(client: &HfClient, query: &str) -> Result<Vec<ModelHit>> {
    Ok(client.list_models(query).await?.iter().filter_map(parse_hit).collect())
}

/// GGUF repositories sorted by trending score (`filter=gguf&sort=trendingScore`).
pub async fn trending_gguf(client: &HfClient, limit: usize) -> Result<Vec<ModelHit>> {
    list(client, &format!("filter=gguf&sort=trendingScore&limit={limit}")).await
}

/// GGUF repositories sorted by downloads.
pub async fn top_downloads_gguf(client: &HfClient, limit: usize) -> Result<Vec<ModelHit>> {
    list(client, &format!("filter=gguf&sort=downloads&limit={limit}")).await
}

/// GGUF repositories matching free text, most downloaded first. The query is percent-encoded, so a
/// Chinese query reaches the API as UTF-8 and is matched against the repository's name and tags.
pub async fn search_gguf(client: &HfClient, query: &str, limit: usize) -> Result<Vec<ModelHit>> {
    list(client, &format!("filter=gguf&search={}&sort=downloads&limit={limit}", pct_encode(query, false))).await
}

/// The next slice of search hits worth probing, as a range into the hit list.
///
/// A search page shows `target` cards, but a hit can fail to probe (no runnable
/// files, an unsupported architecture, a registry error). Probing only the first
/// `target` hits and dropping the failures can leave a single card on screen
/// even when the registries returned plenty of matches (issue #294), so the
/// caller probes in batches and asks again until the page is full or the hits
/// run out. Each batch probes at most the number of cards still missing, so a
/// page that fills on the first batch costs no extra probes.
pub fn next_probe_batch(attempted: usize, total: usize, collected: usize, target: usize) -> Option<std::ops::Range<usize>> {
    if collected >= target || attempted >= total {
        return None;
    }
    let end = (attempted + (target - collected)).min(total);
    Some(attempted..end)
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct QuantizedVariants {
    /// GGUF repositories of the model (runnable by llama.cpp), most downloaded first.
    pub gguf: Vec<ModelHit>,
    /// Other quantised formats (AWQ, GPTQ, MLX, ...): listed so the user knows, not runnable here.
    pub other: Vec<ModelHit>,
}

/// Repositories that quantise `repo` (`filter=base_model:quantized:{repo}`), split into GGUF and others.
pub async fn quantized_variants(client: &HfClient, repo: &str, limit: usize) -> Result<QuantizedVariants> {
    let f = pct_encode(&format!("base_model:quantized:{repo}"), true);
    let q_gguf = format!("filter={f}&filter=gguf&sort=downloads&limit={limit}");
    let q_all = format!("filter={f}&sort=downloads&limit={limit}");
    let (gguf, all) = tokio::join!(list(client, &q_gguf), list(client, &q_all));
    let gguf = gguf?;
    let ids: std::collections::HashSet<&str> = gguf.iter().map(|h| h.id.as_str()).collect();
    let other = all.unwrap_or_default().into_iter().filter(|h| !ids.contains(h.id.as_str())).collect();
    Ok(QuantizedVariants { gguf, other })
}

/// Group listing entries by the model they derive from; entries without a base model group under themselves.
pub fn group_by_base_model(hits: &[ModelHit]) -> BTreeMap<String, Vec<&ModelHit>> {
    let mut m: BTreeMap<String, Vec<&ModelHit>> = BTreeMap::new();
    for h in hits {
        m.entry(h.base_model.clone().unwrap_or_else(|| h.id.clone())).or_default().push(h);
    }
    for v in m.values_mut() {
        v.sort_by(|a, b| b.downloads.cmp(&a.downloads));
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tags_into_base_model_and_quant_hints() {
        let v: Value = serde_json::from_str(
            r#"{"id":"unsloth/Qwen4-35B-A3B-GGUF","likes":5,"downloads":77,"trendingScore":3.5,
            "tags":["gguf","unsloth","base_model:Qwen/Qwen4-35B-A3B","base_model:quantized:Qwen/Qwen4-35B-A3B","8-bit"],
            "pipeline_tag":"image-text-to-text","library_name":"gguf"}"#,
        )
        .unwrap();
        let h = parse_hit(&v).unwrap();
        assert_eq!(h.base_model.as_deref(), Some("Qwen/Qwen4-35B-A3B"));
        assert_eq!(h.relation.as_deref(), Some("quantized"));
        assert!(h.is_gguf);
        assert_eq!(h.quant_tags, vec!["gguf", "8-bit"]);
        assert_eq!(h.trending_score, Some(3.5));
    }

    #[test]
    fn plain_base_model_and_none() {
        let v: Value = serde_json::from_str(r#"{"id":"a/b","tags":["base_model:x/y"]}"#).unwrap();
        let h = parse_hit(&v).unwrap();
        assert_eq!((h.base_model.as_deref(), h.relation.as_deref()), (Some("x/y"), Some("base")));
        let v: Value = serde_json::from_str(r#"{"id":"a/c","tags":[]}"#).unwrap();
        assert_eq!(parse_hit(&v).unwrap().base_model, None);
        assert!(parse_hit(&serde_json::json!({"nope":1})).is_none());
    }

    #[test]
    fn groups_by_base() {
        let mk = |id: &str, base: Option<&str>, d: u64| ModelHit {
            id: id.into(),
            downloads: d,
            likes: 0,
            trending_score: None,
            pipeline_tag: None,
            library_name: None,
            created_at: None,
            is_gguf: true,
            base_model: base.map(str::to_string),
            relation: None,
            quant_tags: vec![],
        };
        let hits = vec![mk("u/a-GGUF", Some("q/a"), 5), mk("b/a-GGUF", Some("q/a"), 50), mk("z/z", None, 1)];
        let g = group_by_base_model(&hits);
        assert_eq!(g.len(), 2);
        assert_eq!(g["q/a"][0].id, "b/a-GGUF");
        assert!(g.contains_key("z/z"));
    }
    #[test]
    fn probe_batches_backfill_past_failed_hits() {
        // First batch: probe as many hits as the page wants.
        assert_eq!(next_probe_batch(0, 20, 0, 6), Some(0..6));
        // Five of the first six failed to probe: ask for five more instead of
        // showing the one card that survived.
        assert_eq!(next_probe_batch(6, 20, 1, 6), Some(6..11));
        // The last batch is clipped to the hits there are.
        assert_eq!(next_probe_batch(18, 20, 1, 6), Some(18..20));
        // A full page, or no hits left, stops probing.
        assert_eq!(next_probe_batch(6, 20, 6, 6), None);
        assert_eq!(next_probe_batch(20, 20, 1, 6), None);
        assert_eq!(next_probe_batch(0, 0, 0, 6), None);
    }
}
