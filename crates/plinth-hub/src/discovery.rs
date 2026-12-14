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

/// Probe search hits until `target` of them succeed, the hits run out, or `deadline` passes.
///
/// A search page shows `target` cards, but a hit can fail to probe (no runnable
/// files, an unsupported architecture, a registry error). Probing only the first
/// `target` hits and dropping the failures can leave a single card on screen
/// even when the registries returned plenty of matches (issue #294). Slots are
/// refilled as probes finish rather than in batches: whenever a probe fails,
/// the next untried hit starts at once, so one slow hit cannot hold up the
/// backfill until the deadline while fast later hits sit untried. Successful
/// plus in-flight probes never exceed `target`, so a page that fills on the
/// first wave costs no extra probes, and one shared deadline bounds the whole
/// search however many hits it takes. Results come back in hit order, with the
/// last probe error alongside for the caller to report when nothing succeeded.
pub async fn probe_until_full<T, E, F, Fut>(total: usize, target: usize, deadline: tokio::time::Instant, mut probe: F) -> (Vec<(usize, T)>, Option<E>)
where
    T: Send + 'static,
    E: Send + 'static,
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = std::result::Result<T, E>> + Send + 'static,
{
    let mut got: Vec<(usize, T)> = vec![];
    let mut last_err: Option<E> = None;
    let mut next = 0;
    let mut set = tokio::task::JoinSet::new();
    loop {
        while got.len() + set.len() < target && next < total {
            let i = next;
            next += 1;
            let fut = probe(i);
            set.spawn(async move { (i, fut.await) });
        }
        if set.is_empty() {
            break;
        }
        match tokio::time::timeout_at(deadline, set.join_next()).await {
            Ok(Some(Ok((i, Ok(v))))) => {
                got.push((i, v));
                if got.len() >= target {
                    set.abort_all();
                    break;
                }
            }
            Ok(Some(Ok((_, Err(e))))) => last_err = Some(e),
            Ok(Some(Err(_))) => {}
            Ok(None) => break,
            Err(_) => {
                set.abort_all();
                break;
            }
        }
    }
    got.sort_by_key(|g| g.0);
    (got, last_err)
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
    #[tokio::test(start_paused = true)]
    async fn probe_refills_slots_as_failures_finish() {
        use std::sync::{Arc, Mutex};
        use std::time::Duration;
        // Hit 0 hangs past the deadline, hits 1..6 fail at once, and the later
        // hits succeed at once. Batch probing would wait on hit 0 and show
        // nothing; refilling each failed slot returns hits 6..11 as cards at
        // the deadline (hit 0 keeps the sixth slot until then), in hit order.
        let started = Arc::new(Mutex::new(vec![]));
        let probe = {
            let started = started.clone();
            move |i: usize| {
                started.lock().unwrap().push(i);
                async move {
                    match i {
                        0 => {
                            tokio::time::sleep(Duration::from_secs(60)).await;
                            Ok(i)
                        }
                        1..=5 => Err("no runnable files"),
                        _ => Ok(i),
                    }
                }
            }
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(40);
        let (got, last_err) = probe_until_full(20, 6, deadline, probe).await;
        let ids: Vec<usize> = got.into_iter().map(|g| g.1).collect();
        assert_eq!(ids, vec![6, 7, 8, 9, 10]);
        assert_eq!(last_err, Some("no runnable files"));
        // No hit past the ones needed was probed.
        assert_eq!(*started.lock().unwrap(), (0..=10).collect::<Vec<_>>());
    }

    #[tokio::test(start_paused = true)]
    async fn probe_stops_at_deadline_and_when_hits_run_out() {
        use std::time::Duration;
        // Every probe hangs: the shared deadline ends the search with nothing.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(40);
        let (got, last_err) = probe_until_full(20, 6, deadline, |i: usize| async move {
            tokio::time::sleep(Duration::from_secs(60)).await;
            Ok::<usize, &str>(i)
        })
        .await;
        assert!(got.is_empty());
        assert_eq!(last_err, None);
        // Fewer hits than the page wants: keep what succeeded, report the error.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(40);
        let (got, last_err) = probe_until_full(3, 6, deadline, |i: usize| async move {
            if i == 1 { Err("registry error") } else { Ok(i) }
        })
        .await;
        assert_eq!(got, vec![(0, 0), (2, 2)]);
        assert_eq!(last_err, Some("registry error"));
    }
}
