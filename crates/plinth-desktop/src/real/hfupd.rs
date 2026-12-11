//! "This model has a newer version on Hugging Face" for models Plinth downloaded.
//!
//! At download time the file fingerprints (the Hub's LFS SHA-256) and the repository's commit are remembered in
//! `desktop-ui.json` (`hf_seen`). A check asks the Hub for the commit (one small request); only when it moved does it
//! compare the fingerprints of the files that were downloaded, so a README edit is not announced as a new model.
//! Nothing is downloaded by a check.

use super::{hubmap, state::{now_ms, App}};
use plinth_hub::RepoSource;
use serde_json::{json, Map, Value};
use std::{collections::BTreeMap, sync::Arc};
use tauri::AppHandle;

pub const MAX_REPOS: usize = 8;

/// What changed, comparing remembered fingerprints with the Hub's: `(path, "changed" | "removed")`.
pub fn changed_files(seen: &BTreeMap<String, String>, now: &[(String, Option<String>)]) -> Vec<(String, &'static str)> {
    let mut out = vec![];
    for (path, old) in seen {
        match now.iter().find(|(p, _)| p == path) {
            None => out.push((path.clone(), "removed")),
            Some((_, Some(new))) if !new.eq_ignore_ascii_case(old) => out.push((path.clone(), "changed")),
            _ => {}
        }
    }
    out
}

fn seen_files(v: &Value) -> BTreeMap<String, String> {
    v["files"].as_object().map(|m| m.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect()).unwrap_or_default()
}

/// Remember the fingerprints of what was just downloaded, and (in the background) the repository's commit.
pub fn remember(app: &Arc<App>, repo: &str, files: &[(String, u64, Option<String>)]) {
    let map: Map<String, Value> = files.iter().filter_map(|(p, _, s)| s.as_ref().map(|s| (p.clone(), json!(s)))).collect();
    if map.is_empty() {
        return;
    }
    {
        let mut ui = app.ui.lock().unwrap();
        if !ui["hf_seen"].is_object() {
            ui["hf_seen"] = json!({});
        }
        // Files of other variants of the same repository stay remembered.
        let mut all = seen_files(&ui["hf_seen"][repo]);
        for (k, v) in &map {
            all.insert(k.clone(), v.as_str().unwrap_or("").to_string());
        }
        ui["hf_seen"][repo] = json!({ "files": all, "commit": ui["hf_seen"][repo]["commit"].clone(), "at_ms": now_ms() });
    }
    app.save_ui();
    let (a, r) = (app.clone(), repo.to_string());
    tokio::spawn(async move {
        if let Some(sha) = commit_of(&a, &r).await {
            a.ui.lock().unwrap()["hf_seen"][&r]["commit"] = json!(sha);
            a.save_ui();
        }
    });
}

async fn commit_of(app: &Arc<App>, repo: &str) -> Option<String> {
    let c = app.hub_client().ok()?;
    let v = c.model_info(repo, "main").await.ok()?;
    v["sha"].as_str().map(String::from)
}

/// The repositories Plinth downloaded (not imports).
fn downloaded_repos(root: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = super::library::list(root).into_iter().filter(|e| e["source"] == "download").filter_map(|e| e["repo"].as_str().map(String::from)).collect();
    v.sort();
    v.dedup();
    v.truncate(MAX_REPOS);
    v
}

/// Ask the Hub about every downloaded repository. Returns the list of repositories with a newer version.
pub async fn check(app: &Arc<App>, h: Option<&AppHandle>) -> Result<Value, String> {
    let root = app.library_root().await;
    let repos = { let r = root.clone(); tokio::task::spawn_blocking(move || downloaded_repos(&r)).await.map_err(|e| e.to_string())? };
    let mut updates: Vec<Value> = vec![];
    let mut checked = 0;
    for repo in repos {
        let seen = app.ui.lock().unwrap()["hf_seen"][&repo].clone();
        let Some(latest) = commit_of(app, &repo).await else { continue };
        checked += 1;
        if seen.is_null() {
            // Downloaded before this check existed: this is the baseline, not news.
            app.ui.lock().unwrap()["hf_seen"][&repo] = json!({ "files": {}, "commit": latest, "at_ms": now_ms() });
            continue;
        }
        if seen["commit"].as_str() == Some(latest.as_str()) {
            continue;
        }
        let old_files = seen_files(&seen);
        if old_files.is_empty() {
            app.ui.lock().unwrap()["hf_seen"][&repo]["commit"] = json!(latest);
            continue;
        }
        app.probes.lock().unwrap().remove(&repo.to_ascii_lowercase());
        let (rep, _) = hubmap::probe_cached_source(app, &repo, "main", Some(RepoSource::HuggingFace)).await?;
        let now: Vec<(String, Option<String>)> = rep.variants.iter().flat_map(|v| v.files.iter().map(|f| (f.path.clone(), f.sha256.clone()))).collect();
        let changed = changed_files(&old_files, &now);
        if changed.is_empty() {
            app.ui.lock().unwrap()["hf_seen"][&repo]["commit"] = json!(latest);
            continue;
        }
        updates.push(json!({
            "repo": repo, "name": repo.rsplit('/').next().unwrap_or(&repo), "commit": latest, "checked_ms": now_ms(),
            "changed": changed.iter().map(|(p, k)| json!({ "path": p, "kind": k })).collect::<Vec<_>>(),
        }));
    }
    let known: Vec<String> = app.ui.lock().unwrap()["hf_updates"].as_array().map(|a| a.iter().filter_map(|u| u["repo"].as_str().map(String::from)).collect()).unwrap_or_default();
    for u in &updates {
        let repo = u["repo"].as_str().unwrap_or("");
        if !known.iter().any(|k| k == repo) {
            if let Some(h) = h {
                app.log(h, "info", "hub", format!("{repo} has a new version on Hugging Face ({} files changed fingerprint)", u["changed"].as_array().map(|a| a.len()).unwrap_or(0)));
                super::notify::send(app, h, "update", "model_updated", &[("name", json!(u["name"].as_str().unwrap_or(repo)))]);
            }
        }
    }
    {
        let mut ui = app.ui.lock().unwrap();
        // keep earlier notices that were not dismissed and not re-checked
        let mut merged: Vec<Value> = ui["hf_updates"].as_array().cloned().unwrap_or_default().into_iter().filter(|u| !updates.iter().any(|n| n["repo"] == u["repo"])).collect();
        merged.extend(updates.clone());
        ui["hf_updates"] = json!(merged);
        ui["hf_checked_ms"] = json!(now_ms());
    }
    app.save_ui();
    let _ = checked;
    Ok(app.ui.lock().unwrap()["hf_updates"].clone())
}

/// "Got it": the remembered state becomes the current one and the notice goes away.
pub async fn dismiss(app: &Arc<App>, repo: &str) -> Value {
    let latest = commit_of(app, repo).await;
    let files: Option<BTreeMap<String, String>> = match hubmap::probe_cached_source(app, repo, "main", Some(RepoSource::HuggingFace)).await {
        Ok((rep, _)) => {
            let now: Vec<(String, Option<String>)> = rep.variants.iter().flat_map(|v| v.files.iter().map(|f| (f.path.clone(), f.sha256.clone()))).collect();
            let old = seen_files(&app.ui.lock().unwrap()["hf_seen"][repo]);
            Some(old.keys().filter_map(|p| now.iter().find(|(n, _)| n == p).and_then(|(_, s)| s.clone()).map(|s| (p.clone(), s))).collect())
        }
        Err(_) => None,
    };
    {
        let mut ui = app.ui.lock().unwrap();
        if let Some(c) = latest {
            ui["hf_seen"][repo]["commit"] = json!(c);
        }
        if let Some(f) = files {
            ui["hf_seen"][repo]["files"] = json!(f);
        }
        let rest: Vec<Value> = ui["hf_updates"].as_array().cloned().unwrap_or_default().into_iter().filter(|u| u["repo"] != repo).collect();
        ui["hf_updates"] = json!(rest);
    }
    app.save_ui();
    app.ui.lock().unwrap()["hf_updates"].clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen() -> BTreeMap<String, String> {
        BTreeMap::from([("a.gguf".to_string(), "aa".to_string()), ("b.gguf".to_string(), "bb".to_string())])
    }

    #[test]
    fn same_fingerprints_are_not_an_update() {
        let now = vec![("a.gguf".to_string(), Some("AA".to_string())), ("b.gguf".to_string(), Some("bb".to_string())), ("new.gguf".to_string(), Some("n".to_string()))];
        assert!(changed_files(&seen(), &now).is_empty());
    }

    #[test]
    fn a_changed_or_removed_file_is_reported() {
        let now = vec![("a.gguf".to_string(), Some("zz".to_string()))];
        assert_eq!(changed_files(&seen(), &now), vec![("a.gguf".to_string(), "changed"), ("b.gguf".to_string(), "removed")]);
    }

    #[test]
    fn a_file_without_a_published_fingerprint_is_not_guessed_about() {
        let now = vec![("a.gguf".to_string(), None), ("b.gguf".to_string(), Some("bb".to_string()))];
        assert!(changed_files(&seen(), &now).is_empty());
    }
}
