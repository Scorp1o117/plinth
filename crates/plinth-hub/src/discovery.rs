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
    let hits = list(client, &format!("filter=gguf&search={}&sort=downloads&limit={limit}", pct_encode(query, false))).await?;
    // A registry can answer a GGUF-filtered query with repositories that are not GGUF (for example
    // when the filter is ignored). Drop those before applying the requested limit so non-GGUF hits
    // can never take slots from the GGUF-only search.
    Ok(hits.into_iter().filter(|h| h.is_gguf).take(limit).collect())
}

/// Native NInfer repositories (`library_name: ninfer`) matching free text, most downloaded first.
pub async fn search_ninfer(client: &HfClient, query: &str, limit: usize) -> Result<Vec<ModelHit>> {
    list(client, &format!("filter=ninfer&search={}&sort=downloads&limit={limit}", pct_encode(query, false))).await
}

/// One list from several search answers: one entry per repository (ids are case-insensitive), taking
/// turns between the answers so each format's best matches stay near the top instead of the larger
/// registry burying the other one.
pub fn merge_hits(lists: Vec<Vec<ModelHit>>) -> Vec<ModelHit> {
    let mut seen = std::collections::HashSet::new();
    let lists: Vec<Vec<ModelHit>> = lists
        .into_iter()
        .map(|list| list.into_iter().filter(|h| seen.insert(h.id.to_ascii_lowercase())).collect())
        .collect();
    let longest = lists.iter().map(Vec::len).max().unwrap_or(0);
    let mut merged = Vec::new();
    for i in 0..longest {
        for list in &lists {
            if let Some(hit) = list.get(i) {
                merged.push(hit.clone());
            }
        }
    }
    merged
}

/// GGUF and native NInfer repositories matching free text, merged so both formats stay visible. A
/// failure of one search is ignored while the other answers, so a registry that rejects the NInfer
/// filter never hides the GGUF hits.
pub async fn search_models(client: &HfClient, query: &str, limit: usize) -> Result<Vec<ModelHit>> {
    let (gguf, ninfer) = tokio::join!(search_gguf(client, query, limit), search_ninfer(client, query, limit));
    match (gguf, ninfer) {
        (Ok(g), Ok(n)) => Ok(merge_hits(vec![g, n])),
        (Ok(g), Err(_)) => Ok(g),
        (Err(_), Ok(n)) => Ok(n),
        (Err(e), Err(_)) => Err(e),
    }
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
/// last failed hit's error alongside (use [`probe_until_full_errors`] for every error).
pub async fn probe_until_full<T, E, F, Fut>(total: usize, target: usize, deadline: tokio::time::Instant, probe: F) -> (Vec<(usize, T)>, Option<E>)
where
    T: Send + 'static,
    E: Send + 'static,
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = std::result::Result<T, E>> + Send + 'static,
{
    let (got, errors) = probe_until_full_errors(total, target, deadline, probe).await;
    (got, errors.into_iter().last().map(|(_, e)| e))
}

/// Like [`probe_until_full`], but records every failed probe with the hit index that failed,
/// in hit order. Keeping only one error lets a later permanent failure overwrite an earlier
/// transient one; callers need the full list to tell an outage from a permanently invalid hit.
pub async fn probe_until_full_errors<T, E, F, Fut>(total: usize, target: usize, deadline: tokio::time::Instant, mut probe: F) -> (Vec<(usize, T)>, Vec<(usize, E)>)
where
    T: Send + 'static,
    E: Send + 'static,
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = std::result::Result<T, E>> + Send + 'static,
{
    let mut got: Vec<(usize, T)> = vec![];
    let mut errors: Vec<(usize, E)> = vec![];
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
            Ok(Some(Ok((i, Err(e))))) => errors.push((i, e)),
            Ok(Some(Err(_))) => {}
            Ok(None) => break,
            Err(_) => {
                set.abort_all();
                break;
            }
        }
    }
    got.sort_by_key(|g| g.0);
    errors.sort_by_key(|e| e.0);
    (got, errors)
}

/// Probe one further page of hits starting at `start`, using [`probe_until_full`] on the
/// hits that have not been tried yet. Returns the cards in hit order, the index of the
/// first hit the next page should start from (all started probes are consumed, including
/// ones still running when `deadline` passes), and the last failed hit's error (use
/// [`probe_page_errors`] for every error).
///
/// The caller keeps the hit list between pages, so probing the next page never revisits
/// hits a previous page already tried and results keep the order of the original search.
pub async fn probe_page<T, E, F, Fut>(total: usize, start: usize, target: usize, deadline: tokio::time::Instant, probe: F) -> (Vec<(usize, T)>, usize, Option<E>)
where
    T: Send + 'static,
    E: Send + 'static,
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = std::result::Result<T, E>> + Send + 'static,
{
    let (got, next, errors) = probe_page_errors(total, start, target, deadline, probe).await;
    (got, next, errors.into_iter().last().map(|(_, e)| e))
}

/// Like [`probe_page`], but returns every failed probe with its absolute hit index in hit order.
pub async fn probe_page_errors<T, E, F, Fut>(total: usize, start: usize, target: usize, deadline: tokio::time::Instant, mut probe: F) -> (Vec<(usize, T)>, usize, Vec<(usize, E)>)
where
    T: Send + 'static,
    E: Send + 'static,
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = std::result::Result<T, E>> + Send + 'static,
{
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let start = start.min(total);
    if start >= total || target == 0 {
        return (vec![], start, vec![]);
    }
    let remaining = total - start;
    let started = Arc::new(AtomicUsize::new(0));
    let mark = started.clone();
    let wrapped = move |j: usize| {
        // probe_until_full_errors asks for indexes in increasing order, so the furthest started index + 1 is the
        // number of hits this page consumed. Any hit still in flight at the deadline is skipped, not retried.
        mark.fetch_max(j + 1, Ordering::SeqCst);
        probe(start + j)
    };
    let (got, errors) = probe_until_full_errors(remaining, target, deadline, wrapped).await;
    let consumed = started.load(Ordering::SeqCst).min(remaining);
    (
        got.into_iter().map(|(j, v)| (start + j, v)).collect(),
        start + consumed,
        errors.into_iter().map(|(j, e)| (start + j, e)).collect(),
    )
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
    fn merged_search_keeps_one_entry_per_repository_and_takes_turns_between_formats() {
        let mk = |id: &str, downloads: u64, is_gguf: bool| ModelHit {
            id: id.into(),
            downloads,
            likes: 0,
            trending_score: None,
            pipeline_tag: None,
            library_name: None,
            created_at: None,
            is_gguf,
            base_model: None,
            relation: None,
            quant_tags: vec![],
        };
        let gguf = vec![mk("neroued/Qwen3.8-27B-NInfer", 100, true), mk("unsloth/Qwen3.8-27B-GGUF", 500, true)];
        let ninfer = vec![mk("NEROUED/qwen3.8-27b-ninfer", 100, false), mk("WaveCut/Qwen4-35B-A3B-NInfer-all", 300, false)];
        let merged = merge_hits(vec![gguf, ninfer]);
        let ids: Vec<&str> = merged.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, vec!["neroued/Qwen3.8-27B-NInfer", "WaveCut/Qwen4-35B-A3B-NInfer-all", "unsloth/Qwen3.8-27B-GGUF"]);
        assert!(merged[0].is_gguf, "a repository found by both searches keeps the first entry for its id");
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

    #[tokio::test(start_paused = true)]
    async fn probe_page_continues_after_the_previous_page_and_ends_at_the_list_end() {
        use std::sync::{Arc, Mutex};
        use std::time::Duration;
        let all = || {
            let started = Arc::new(Mutex::new(vec![]));
            let probe = {
                let started = started.clone();
                move |i: usize| {
                    started.lock().unwrap().push(i);
                    async move { Ok::<usize, &str>(i) }
                }
            };
            (started, probe)
        };
        // Page one probes 0..6 of 14 hits.
        let (started1, probe1) = all();
        let (got1, next1, err1) = probe_page(14, 0, 6, tokio::time::Instant::now() + Duration::from_secs(40), probe1).await;
        assert_eq!(got1.iter().map(|g| g.1).collect::<Vec<_>>(), (0..6).collect::<Vec<_>>());
        assert_eq!(next1, 6);
        assert_eq!(err1, None);
        assert_eq!(*started1.lock().unwrap(), (0..6).collect::<Vec<_>>());
        // Page two starts at hit 6, not at zero again, and never repeats an earlier hit.
        let (started2, probe2) = all();
        let (got2, next2, _) = probe_page(14, next1, 6, tokio::time::Instant::now() + Duration::from_secs(40), probe2).await;
        assert_eq!(got2.iter().map(|g| g.1).collect::<Vec<_>>(), (6..12).collect::<Vec<_>>());
        assert_eq!(next2, 12);
        assert_eq!(*started2.lock().unwrap(), (6..12).collect::<Vec<_>>());
        // Last page has fewer hits than asked for and ends the list.
        let (_, probe3) = all();
        let (got3, next3, _) = probe_page(14, next2, 6, tokio::time::Instant::now() + Duration::from_secs(40), probe3).await;
        assert_eq!(got3.iter().map(|g| g.1).collect::<Vec<_>>(), vec![12, 13]);
        assert_eq!(next3, 14);
        // Past the end nothing is probed and the next index stays there.
        let (started4, probe4) = all();
        let (got4, next4, _) = probe_page(14, next3, 6, tokio::time::Instant::now() + Duration::from_secs(40), probe4).await;
        assert!(got4.is_empty());
        assert_eq!(next4, 14);
        assert!(started4.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn probe_page_refills_failures_from_the_next_page_and_stops_when_exhausted() {
        use std::sync::{Arc, Mutex};
        use std::time::Duration;
        // Hits 0..6 were shown on page one. On page two hits 6 and 7 fail at once, so hits 8..13
        // fill the page in their original order; the next cursor starts at 14.
        let started = Arc::new(Mutex::new(vec![]));
        let probe = {
            let started = started.clone();
            move |i: usize| {
                started.lock().unwrap().push(i);
                async move {
                    if i == 6 || i == 7 {
                        Err("no runnable files")
                    } else {
                        Ok(i)
                    }
                }
            }
        };
        let (got, next, last_err) = probe_page(16, 6, 6, tokio::time::Instant::now() + Duration::from_secs(40), probe).await;
        assert_eq!(got.iter().map(|g| g.1).collect::<Vec<_>>(), (8..14).collect::<Vec<_>>());
        assert_eq!(got.iter().map(|g| g.0).collect::<Vec<_>>(), (8..14).collect::<Vec<_>>());
        assert_eq!(next, 14);
        assert_eq!(last_err, Some("no runnable files"));
        assert_eq!(*started.lock().unwrap(), (6..14).collect::<Vec<_>>());
        // All remaining hits fail: the page is empty and the list is finished, so the caller stops.
        let probe = |_i: usize| async move { Err::<usize, &str>("registry error") };
        let (got, next, last_err) = probe_page(16, next, 6, tokio::time::Instant::now() + Duration::from_secs(40), probe).await;
        assert!(got.is_empty());
        assert_eq!(next, 16);
        assert_eq!(last_err, Some("registry error"));
    }

    #[tokio::test(start_paused = true)]
    async fn probe_until_full_errors_keeps_every_failed_hit_and_its_error() {
        use std::time::Duration;
        // A transient failure at hit 0, a permanent one at hit 1 and another error at hit 3 all
        // survive alongside the successful hit 2, in hit order.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(40);
        let (got, errors) = probe_until_full_errors(4, 6, deadline, |i: usize| async move {
            match i {
                0 | 3 => Err("503"),
                1 => Err("card_no_gguf"),
                _ => Ok(i),
            }
        })
        .await;
        assert_eq!(got, vec![(2, 2)]);
        assert_eq!(errors, vec![(0, "503"), (1, "card_no_gguf"), (3, "503")]);
    }

    #[tokio::test(start_paused = true)]
    async fn probe_page_errors_uses_absolute_hit_indexes_and_keeps_all_failures() {
        use std::time::Duration;
        // Page two starts at hit 4: 4 is permanently invalid, 5 succeeds, 6 is an outage and 7
        // fills the second slot. Both errors keep their absolute hit indexes.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(40);
        let (got, next, errors) = probe_page_errors(10, 4, 2, deadline, |i: usize| async move {
            match i {
                4 => Err("card_no_gguf"),
                6 => Err("503"),
                _ => Ok(i),
            }
        })
        .await;
        assert_eq!(got, vec![(5, 5), (7, 7)]);
        assert_eq!(next, 8);
        assert_eq!(errors, vec![(4, "card_no_gguf"), (6, "503")]);
    }
}
