//! The earlier Plinth (the prototype) kept its files in `%APPDATA%\Plinth` too. Plinth never touches those files. It only
//! reads `data\config.json` and the `data\models` folders to offer, once, to add the model folders it finds to the new
//! library by reference (a hard link on the same disk, otherwise the file stays where it is; nothing is copied or moved).

use super::{
    library::{self, is_weights, walk},
    state::App,
};
use plinth_core::msg::{Code, Coded};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tauri::AppHandle;

/// `PLINTH_LEGACY_DIR` points tests at a fixture; otherwise `%APPDATA%\Plinth` (Windows), `$XDG_CONFIG_HOME/Plinth`
/// or `~/.config/Plinth` on Unix.
pub fn legacy_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("PLINTH_LEGACY_DIR") {
        return Some(PathBuf::from(d));
    }
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("Plinth"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").filter(|h| !h.is_empty()).map(|h| PathBuf::from(h).join(".config")))
            .map(|d| d.join("Plinth"))
    }
}

pub fn looks_like_earlier_plinth(dir: &Path) -> bool {
    dir.join("data").join("config.json").is_file() || dir.join("runtime-roots.json").is_file() || dir.join("data").join("runtime-roots.json").is_file()
}

fn collect_model_dirs(v: &Value, out: &mut Vec<PathBuf>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                if matches!(k.as_str(), "modelDir" | "model_dir" | "modelsDir") {
                    if let Some(s) = x.as_str().filter(|s| !s.trim().is_empty()) {
                        out.push(PathBuf::from(s));
                    }
                } else {
                    collect_model_dirs(x, out);
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| collect_model_dirs(x, out)),
        _ => {}
    }
}

/// Folders of the earlier Plinth that hold model weights: `(folder, weight files, bytes)`.
pub fn scan(dir: &Path) -> Vec<(PathBuf, usize, u64)> {
    let mut cands: Vec<PathBuf> = vec![];
    if let Ok(t) = std::fs::read_to_string(dir.join("data").join("config.json")) {
        if let Ok(v) = serde_json::from_str::<Value>(&t) {
            collect_model_dirs(&v, &mut cands);
        }
    }
    if let Ok(rd) = std::fs::read_dir(dir.join("data").join("models")) {
        for e in rd.flatten() {
            if e.path().is_dir() {
                cands.push(e.path());
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut out = vec![];
    for c in cands {
        let key = c.to_string_lossy().to_ascii_lowercase().replace('/', "\\").trim_end_matches('\\').to_string();
        if !c.is_dir() || !seen.insert(key) {
            continue;
        }
        let mut files = vec![];
        walk(&c, &c, &mut files, 0);
        files.retain(|f| is_weights(&f.0));
        if !files.is_empty() {
            out.push((c, files.len(), files.iter().map(|f| f.1).sum()));
        }
    }
    out
}

fn state(app: &App) -> Value {
    app.ui.lock().unwrap().get("legacy_notice").cloned().unwrap_or_else(|| json!({}))
}

/// What the UI shows: nothing (not found, nothing to import, or already answered), or the folders on offer.
pub async fn notice(app: &Arc<App>) -> Value {
    let st = state(app);
    if st["dismissed"] == json!(true) {
        return json!({ "show": false, "reason": "dismissed" });
    }
    let Some(dir) = legacy_dir().filter(|d| looks_like_earlier_plinth(d)) else { return json!({ "show": false, "reason": "not_found" }) };
    let root = app.library_root().await;
    let imported: Vec<String> = library::list(&root).iter().filter(|e| e["source"] == "import").filter_map(|e| e["path"].as_str().map(|s| s.to_ascii_lowercase().replace('/', "\\"))).collect();
    let d2 = dir.clone();
    let found = tokio::task::spawn_blocking(move || scan(&d2)).await.unwrap_or_default();
    let folders: Vec<Value> = found
        .into_iter()
        .map(|(p, n, b)| {
            let already = imported.iter().any(|i| *i == p.to_string_lossy().to_ascii_lowercase().replace('/', "\\"));
            json!({ "path": p.to_string_lossy(), "name": p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), "files": n, "bytes": b, "imported": already })
        })
        .collect();
    let todo = folders.iter().filter(|f| f["imported"] != json!(true)).count();
    json!({
        "show": todo > 0, "reason": if todo > 0 { "found" } else { "nothing_to_import" }, "dir": dir.to_string_lossy(), "folders": folders,
        "note": Coded::new(Code::LegacyNote).to_json(),
    })
}

pub fn dismiss(app: &Arc<App>) -> Value {
    {
        let mut ui = app.ui.lock().unwrap();
        ui["legacy_notice"] = json!({ "dismissed": true });
    }
    app.save_ui();
    json!({ "dismissed": true })
}

/// Import the chosen folders one after the other (each is a normal import with progress events).
pub async fn import(app: &Arc<App>, h: &AppHandle, paths: Vec<String>) -> Result<Value, String> {
    let n = notice(app).await;
    let allowed: Vec<String> = n["folders"].as_array().map(|a| a.iter().filter_map(|f| f["path"].as_str().map(|s| s.to_string())).collect()).unwrap_or_default();
    let mut results = vec![];
    for p in paths {
        // Only folders the scan offered: the command cannot be used to import an arbitrary path under this name.
        if !allowed.iter().any(|a| a.eq_ignore_ascii_case(&p)) {
            results.push(json!({ "path": p, "ok": false, "message": Coded::new(Code::LegacyNotListed).to_json() }));
            continue;
        }
        match library::import_folder(app, h, p.clone(), true, vec![], false).await {
            Ok(v) => results.push(json!({ "path": p, "ok": true, "result": v })),
            Err(e) => results.push(json!({ "path": p, "ok": false, "message": e })),
        }
    }
    let all_done = results.iter().all(|r| r["ok"] == json!(true));
    if all_done {
        dismiss(app);
    }
    Ok(json!({ "results": results }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_model_folders_from_config_and_models_dir_and_ignores_empty_ones() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        let a = d.join("data").join("models").join("llama");
        let b = d.join("elsewhere").join("pack");
        let empty = d.join("data").join("models").join("strata");
        for x in [&a, &b, &empty] {
            std::fs::create_dir_all(x).unwrap();
        }
        std::fs::write(a.join("m.gguf"), vec![0u8; 10]).unwrap();
        std::fs::write(b.join("p.strata"), vec![0u8; 20]).unwrap();
        std::fs::write(d.join("data").join("config.json"), format!(r#"[{{"id":"x","modelDir":{}}},{{"id":"y","modelDir":{}}}]"#, serde_json::to_string(&b.to_string_lossy()).unwrap(), serde_json::to_string(&empty.to_string_lossy()).unwrap())).unwrap();
        assert!(looks_like_earlier_plinth(d));
        let mut got: Vec<_> = scan(d).into_iter().map(|(p, n, bytes)| (p.file_name().unwrap().to_string_lossy().to_string(), n, bytes)).collect();
        got.sort();
        assert_eq!(got, vec![("llama".to_string(), 1, 10), ("pack".to_string(), 1, 20)]);
    }

    #[test]
    fn a_folder_without_the_old_files_is_not_an_earlier_plinth() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("settings.json"), "{}").unwrap();
        assert!(!looks_like_earlier_plinth(t.path()));
    }
}
