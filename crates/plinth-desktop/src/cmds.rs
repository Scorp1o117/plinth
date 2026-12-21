//! Tauri commands from ADR 0002 (plus `pick_folder`, `download_pause`, `chat_*`, listed in the README).
//! Each takes at most one `req` object so the JS side passes `{ req: {...} }`.

use crate::{
    catalog::{self, ModelCard, ProbeReport, Verdict},
    mock::{err, m as mj, mp, now_ms, volumes, LibEntry, LibFile, Mock, Plan, TaskCtl},
    run,
};
use plinth_core::msg::Code;
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};
use std::{path::Path, sync::Arc};
use tauri::{AppHandle, Emitter, State};

type M<'a> = State<'a, Arc<Mock>>;
type R<T> = Result<T, String>;

fn nf(what: &str) -> String {
    err(Code::HubNotFound, &[("what", json!(what))])
}

#[tauri::command]
pub fn hardware_profile(m: M<'_>) -> Value {
    let hw = m.hw();
    json!({
        "source": "mock",
        "probe_ms": 412,
        "cpu": { "name": "Intel Core i7", "cores": 14, "threads": 20 },
        "ram": { "total_gb": 32.0, "free_gb": hw.ram_free_gb },
        "gpus": [{ "name": "NVIDIA GeForce RTX 5070 Ti", "vendor": "nvidia", "vram_gb": hw.vram_gb, "driver": "581.15", "cuda_cc": "12.0" }],
        "volumes": volumes(),
        "os": "Windows 11"
    })
}

#[derive(Deserialize)]
pub struct SearchReq {
    #[serde(default)]
    query: String,
    #[serde(default)]
    sort: String,
}

#[tauri::command]
pub async fn hub_search(m: M<'_>, req: SearchReq) -> R<Vec<ModelCard>> {
    tokio::time::sleep(std::time::Duration::from_millis(450)).await;
    let hw = m.hw();
    if let Some(repo) = catalog::parse_repo(&req.query) {
        return match catalog::card_for(&repo, hw) {
            Some(c) => Ok(vec![c]),
            None => Err(nf(&repo)),
        };
    }
    let v = catalog::search(&req.query, &req.sort, hw);
    if v.is_empty() {
        return Err(nf(req.query.trim()));
    }
    Ok(v)
}

#[derive(Deserialize)]
pub struct SearchPageReq {
    #[serde(default)]
    query: String,
    #[serde(default)]
    sort: String,
    /// Numeric offset of the next page in the demo catalog (opaque to the UI).
    #[serde(default)]
    cursor: Option<String>,
}

/// One page of six demo cards, with a cursor for the rest so the load-more control can be
/// driven against the mock backend without a network.
#[tauri::command]
pub async fn hub_search_page(m: M<'_>, req: SearchPageReq) -> R<Value> {
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    let hw = m.hw();
    if let Some(repo) = catalog::parse_repo(&req.query) {
        return match catalog::card_for(&repo, hw) {
            Some(c) => Ok(json!({ "cards": vec![c], "next": null, "has_more": false })),
            None => Err(nf(&repo)),
        };
    }
    let all = catalog::search(&req.query, &req.sort, hw);
    let start: usize = req.cursor.as_deref().and_then(|c| c.strip_prefix("mock-")).and_then(|n| n.parse().ok()).unwrap_or(0);
    if all.is_empty() && start == 0 {
        return Err(nf(req.query.trim()));
    }
    let cards: Vec<ModelCard> = all.iter().skip(start).take(6).cloned().collect();
    let next_index = start + cards.len();
    let next = (next_index < all.len()).then(|| format!("mock-{next_index}"));
    Ok(json!({ "cards": cards, "next": next, "has_more": next.is_some() }))
}

#[derive(Deserialize)]
pub struct RepoReq {
    repo: String,
}

#[tauri::command]
pub async fn hub_probe(m: M<'_>, req: RepoReq) -> R<ProbeReport> {
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    catalog::probe(&req.repo, m.hw()).ok_or_else(|| nf(&req.repo))
}

#[derive(Deserialize)]
pub struct CompatReq {
    repo: String,
    file: Option<String>,
}

#[tauri::command]
pub fn hub_compat(m: M<'_>, req: CompatReq) -> R<Verdict> {
    let c = catalog::card_for(&req.repo, m.hw()).ok_or_else(|| nf(&req.repo))?;
    let f = req.file.and_then(|n| c.files.iter().find(|f| f.name == n)).unwrap_or(&c.files[c.recommended]);
    Ok(f.verdict.clone())
}

/// The management routes the UI calls, for the demo backend: `/models` from the seeded library, the parameter
/// catalog and the per-model launch file from the throw-away data folder. The real backend forwards these to the
/// gateway; the demo answers them directly so the parameter page can be driven without an engine. The answer has
/// the same `{status, body}` shape `hub_call` returns in the real backend.
#[derive(Deserialize)]
pub struct MockHubReq {
    method: String,
    path: String,
    #[serde(default)]
    query: String,
    #[serde(default)]
    body: Option<Value>,
}

type MR = Result<(u16, Value), (u16, Value)>;

fn q_value(query: &str, key: &str) -> Option<String> {
    let dec = |s: &str| {
        let b = s.as_bytes();
        let mut out = Vec::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' && i + 2 < b.len() {
                if let Some(v) = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
            out.push(if b[i] == b'+' { b' ' } else { b[i] });
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    };
    query.split('&').find_map(|kv| kv.split_once('=').filter(|(k, _)| *k == key).map(|(_, v)| dec(v)))
}

fn mock_params_value(model: &str, path: &str, loaded: Option<plinth_engines::launchfile::Loaded>) -> Value {
    match loaded {
        None => json!({ "model": model, "path": path, "exists": false, "file": Value::Null, "fingerprint": Value::Null }),
        Some(l) => json!({ "model": model, "path": l.path, "exists": true, "file": l.file, "fingerprint": l.fingerprint }),
    }
}

fn mock_params_err(e: plinth_engines::launchfile::ParamError) -> (u16, Value) {
    let e = e.into_manage();
    (e.status, json!({ "error": { "code": e.code, "params": e.params, "message": e.message } }))
}

fn mock_bad(detail: impl Into<String>) -> (u16, Value) {
    let detail = detail.into();
    (400, json!({ "error": { "code": "invalid_request", "params": { "detail": detail }, "message": detail } }))
}

fn mock_unwritable(e: String) -> (u16, Value) {
    (500, json!({ "error": { "code": "params_file_unwritable", "params": { "detail": e }, "message": e } }))
}

#[tauri::command]
pub fn hub_call(m: M<'_>, req: MockHubReq) -> R<Value> {
    let method = req.method.to_ascii_uppercase();
    let r: MR = (|| match (method.as_str(), req.path.as_str()) {
        ("GET", "/models") => {
            let g = m.inner.lock().unwrap();
            let running = g.instance.state == "running";
            let rows: Vec<Value> = g
                .library
                .iter()
                .map(|l| {
                    let first = l.files.first().map(|f| f.name.clone()).unwrap_or_default();
                    json!({
                        "id": l.id, "name": l.name, "api_name": l.name, "vision": false, "mmproj": Value::Null,
                        "auto_load": "deny", "profiles": [], "default_profile": Value::Null,
                        "loaded": running && g.instance.file == first, "repo": l.repo, "files": l.files,
                    })
                })
                .collect();
            Ok((200, json!({ "object": "list", "data": rows })))
        }
        ("GET", "/params/catalog") => match q_value(&req.query, "engine") {
            None => Ok((200, plinth_engines::params::catalog_all())),
            Some(e) => {
                let id: plinth_engines::types::EngineId = match e.parse() {
                    Ok(id) => id,
                    Err(e) => return Err(mock_bad(e)),
                };
                let native = q_value(&req.query, "native").as_deref() == Some("true");
                // `model=` adds what can be read about that model's launch; this mock has no library, so it answers the
                // engine's own catalog (the same list the real route gives for a model that cannot be read).
                let _ = q_value(&req.query, "model");
                Ok((200, json!({ "schemaVersion": plinth_engines::launchfile::SCHEMA_VERSION, "engine": id, "native": native, "owned_flags": plinth_engines::types::extra_args::owned_flags(id), "params": plinth_engines::params::catalog(id, native) })))
            }
        },
        ("POST", "/models/fit") => Ok((200, json!({ "fits": true, "estimated": true, "need_vram_bytes": 8_000_000_000_u64, "need_ram_bytes": 2_000_000_000_u64, "offload": "All on the GPU" }))),
        ("GET", "/models/params") => {
            let files = plinth_engines::launchfile::LaunchFiles::default_root().map_err(mock_unwritable)?;
            let id = q_value(&req.query, "model").ok_or_else(|| mock_bad("add ?model=<id>"))?;
            let path = files.path_for(&id).map_err(|e| mock_params_err(plinth_engines::launchfile::ParamError::Invalid(e)))?;
            let loaded = files.read(&id).map_err(mock_params_err)?;
            Ok((200, mock_params_value(&id, &path.display().to_string(), loaded)))
        }
        ("POST", "/models/params" | "/models/params/reset") => {
            let files = plinth_engines::launchfile::LaunchFiles::default_root().map_err(mock_unwritable)?;
            let b = req.body.unwrap_or(Value::Null);
            let id = b["model"].as_str().ok_or_else(|| mock_bad("model is required"))?;
            let file = if req.path.ends_with("/reset") { None } else {
                Some(serde_json::from_value(b["file"].clone()).map_err(|e| mock_bad(e.to_string()))?)
            };
            let expected: Option<plinth_engines::launchfile::Fingerprint> = serde_json::from_value(b["expected"].clone()).map_err(|e| mock_bad(e.to_string()))?;
            let path = files.path_for(id).map_err(mock_bad)?;
            let (saved, backup) = files.change(id, file.as_ref(), expected.as_ref(), b["recover"] == true).map_err(mock_params_err)?;
            let mut reply = mock_params_value(id, &path.display().to_string(), saved);
            reply["backup"] = json!(backup);
            Ok((200, reply))
        }
        _ => Err((400, json!({ "error": { "code": "hub_route_not_allowed", "params": {}, "message": "the demo backend does not answer this route" } }))),
    })();
    let (status, body) = r.unwrap_or_else(|e| e);
    Ok(json!({ "status": status, "body": body }))
}

#[derive(Deserialize)]
pub struct TierReq {
    vram_gb: Option<f64>,
}

#[tauri::command]
pub fn catalog_starters(m: M<'_>, req: TierReq) -> Value {
    let hw = m.hw();
    let vram = req.vram_gb.unwrap_or(hw.vram_gb);
    let (label, tier) = catalog::tier_label(vram);
    let picks: Vec<Value> = catalog::starters(tier.max(vram.min(tier)), hw.ram_free_gb).into_iter().map(|(role, c)| json!({ "role": role, "card": c })).collect();
    json!({ "tier": label, "tier_vram_gb": tier, "detected_vram_gb": hw.vram_gb, "picks": picks })
}

#[tauri::command]
pub fn library_list(m: M<'_>) -> Vec<LibEntry> {
    m.inner.lock().unwrap().library.clone()
}

/// The role of a file in its model family, as the real backend's `file_kind` names it (issue #163).
fn mock_file_kind(path: &Path) -> &'static str {
    use plinth_core::native::PackRole;
    match plinth_runtime::gguf_peek::file_role(path) {
        PackRole::Vision => "mmproj",
        PackRole::Draft => "draft",
        PackRole::Ple => "ple",
        PackRole::Main => "model",
    }
}

#[derive(Deserialize)]
pub struct ImportReq {
    path: String,
    #[serde(default)]
    confirm: bool,
    #[serde(default)]
    only: Vec<String>,
}

fn scan(dir: &Path, depth: u32, out: &mut Vec<(String, u64)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() && depth < 2 {
            scan(&p, depth + 1, out);
        } else if let Some(ext) = p.extension().and_then(|x| x.to_str()) {
            if ext.eq_ignore_ascii_case("gguf") || ext.eq_ignore_ascii_case("safetensors") {
                if let Ok(md) = e.metadata() {
                    out.push((p.file_name().unwrap().to_string_lossy().into_owned(), md.len()));
                }
            }
        }
    }
}

/// Read-only scan. Nothing is moved, copied or rewritten in the user's folder.
#[tauri::command]
pub fn library_import_folder(m: M<'_>, req: ImportReq) -> R<Value> {
    let p = Path::new(&req.path);
    if !p.is_dir() {
        return Err(err(Code::LibFolderMissing, &[("path", json!(req.path))]));
    }
    let mut files = vec![];
    scan(p, 0, &mut files);
    files.sort();
    if files.is_empty() {
        return Err(err(Code::LibNoWeights, &[]));
    }
    let total: f64 = files.iter().map(|f| f.1 as f64).sum::<f64>() / 1e9;
    let root = m.inner.lock().unwrap().settings["library_root"].as_str().unwrap_or("").to_string();
    let same_volume = !root.is_empty() && root[..1].eq_ignore_ascii_case(&req.path[..1.min(req.path.len())]);
    let guess = files.iter().find_map(|f| {
        let stem = f.0.to_lowercase();
        catalog::all_cards(m.hw()).into_iter().find(|c| stem.contains(&c.name.to_lowercase().replace("-instruct", "")) ).map(|c| c.repo)
    });
    if req.confirm {
        let mut g = m.inner.lock().unwrap();
        let id = format!("lib-{}", g.library.len() + 1);
        let name = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "imported-model".into());
        let repo_for_id = guess.clone().unwrap_or_else(|| format!("local/{name}"));
        let lf: Vec<LibFile> = files.iter().map(|f| LibFile { id: format!("{repo_for_id}/main/{}", f.0), name: f.0.clone(), size_gb: f.1 as f64 / 1e9, hash_state: "unchecked", kind: mock_file_kind(&p.join(&f.0)) }).collect();
        // The row's size is its model files only: a projector or a draft layer is attached, not part of the model (issue #163).
        let size_gb: f64 = lf.iter().filter(|f| f.kind == "model").map(|f| f.size_gb).sum();
        g.library.push(LibEntry { id, repo: guess.clone().unwrap_or_else(|| format!("local/{name}")), name, revision: String::new(), source: "import", path: req.path.clone(), files: lf, size_gb, added_ms: now_ms() });
    }
    Ok(json!({
        "path": req.path, "added": req.confirm, "total_gb": total, "same_volume": same_volume, "guess_repo": guess,
        // The demo backend has one model per folder, shaped like the real scan (issue #39).
        "candidates": [{ "id": format!("local/{}", p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()), "rel": "", "folder": p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(), "format": "gguf", "family": "", "file_count": files.len(), "bytes": files.iter().map(|f| f.1).sum::<u64>(), "size_gb": total }],
        "selected": if req.only.is_empty() { json!([format!("local/{}", p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())]) } else { json!(req.only) },
        "imported": [],
        "files": files.iter().map(|f| json!({ "name": f.0, "size_gb": f.1 as f64 / 1e9 })).collect::<Vec<_>>(),
        "note": if same_volume { mj(Code::LibNoteSameDisk) } else { mj(Code::LibNoteOtherDisk) }
    }))
}

#[derive(Deserialize)]
pub struct RemoveReq {
    id: String,
    #[serde(default)]
    delete_source: bool,
}

/// The demo backend's removal plan: the entry, with no sources outside the library (issue #39).
#[tauri::command]
pub fn library_remove_plan(m: M<'_>, req: RemoveReq) -> R<Value> {
    let g = m.inner.lock().unwrap();
    let l = g.library.iter().find(|x| x.id == req.id).ok_or_else(|| err(Code::LibNotInLibrary, &[("repo", json!(req.id))]))?;
    let bytes = (l.size_gb * 1e9) as u64;
    Ok(json!({
        "id": format!("{}@main", l.repo), "manifest_id": l.repo, "model_dir": l.path,
        "library_files": l.files.iter().map(|f| json!({ "path": format!("{}\\{}", l.path, f.name), "size": (f.size_gb * 1e9) as u64, "link_count": 1 })).collect::<Vec<_>>(),
        "library_bytes": bytes, "blobs": [], "blob_bytes": 0,
        "source_folder": Value::Null, "sources": [], "source_bytes": 0, "shared_sources": [],
        "frees_now_bytes": bytes, "frees_after_empty_bytes": bytes, "blocked": Value::Null,
    }))
}

/// The demo backend's removal: the entry leaves the list.
#[tauri::command]
pub fn library_remove(m: M<'_>, req: RemoveReq) -> R<Value> {
    let mut g = m.inner.lock().unwrap();
    let before = g.library.len();
    g.library.retain(|x| x.id != req.id);
    if g.library.len() == before {
        return Err(err(Code::LibNotInLibrary, &[("repo", json!(req.id))]));
    }
    Ok(json!({ "removed": true, "recycled": [], "frees_now_bytes": 0, "cleared": [] }))
}

#[tauri::command]
pub async fn pick_folder(app: AppHandle) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    app.dialog().file().set_title(crate::i18n::tr("dialog.pick_folder", &[])).blocking_pick_folder().map(|p| p.to_string())
}

/// Choose the PLE table file yourself (issue #62): the GGUF that holds `per_layer_token_embd.weight`,
/// usually the last shard of a multi-shard model. The caller validates it before using it.
#[tauri::command]
pub async fn pick_ple_file(app: AppHandle) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    app.dialog().file().set_title(crate::i18n::tr("dialog.pick_ple_file", &[])).add_filter(crate::i18n::tr("dialog.gguf_filter", &[]), &["gguf"]).blocking_pick_file().map(|p| p.to_string())
}

#[derive(Deserialize)]
pub struct PlanReq {
    repo: String,
    file: Option<String>,
    engine: Option<String>,
    library_root: Option<String>,
}

fn engine_label(id: &str) -> (&'static str, &'static str, u32, bool) {
    // (name, build label, size MB, needs derived pack)
    match id {
        "llama_cpp" => ("llama.cpp", "llama.cpp b6421 (CUDA 12)", 41, false),
        "strata" => ("Strata", "Strata 0.9.4", 380, true),
        "polystrata" => ("PolyStrata", "PolyStrata 0.4.1", 310, false),
        _ => ("Basalt", "Basalt 0.6.2", 220, true),
    }
}

#[tauri::command]
pub fn prepare_plan(m: M<'_>, req: PlanReq) -> R<Value> {
    let c = catalog::card_for(&req.repo, m.hw()).ok_or_else(|| nf(&req.repo))?;
    let f = req.file.as_ref().and_then(|n| c.files.iter().find(|f| &f.name == n)).unwrap_or(&c.files[c.recommended]).clone();
    let engine = req.engine.clone().filter(|e| !e.is_empty()).unwrap_or_else(|| if f.verdict.engine.is_empty() { "llama_cpp".into() } else { f.verdict.engine.clone() });
    if f.verdict.level == "unsupported" {
        return Err(err(Code::PlanUnsupported, &[]));
    }
    let (g_lib, root) = {
        let g = m.inner.lock().unwrap();
        (g.library.clone(), req.library_root.clone().unwrap_or_else(|| g.settings["library_root"].as_str().unwrap_or("D:\\Plinth").to_string()))
    };
    let have = g_lib.iter().any(|l| l.repo == req.repo && l.files.iter().any(|x| x.name == f.name));
    let n = f.split.max(1);
    let downloads: Vec<Value> = (1..=n)
        .map(|i| {
            let name = if n > 1 { f.name.replacen("00001", &format!("{i:05}"), 1) } else { f.name.clone() };
            json!({ "name": name, "size_gb": f.size_gb / n as f64, "reuse": have })
        })
        .collect();
    let reuse_gb = if have { f.size_gb } else { 0.0 };
    let download_gb = f.size_gb - reuse_gb;
    let (ename, elabel, emb, needs_convert) = engine_label(&engine);
    let installed = m.inner.lock().unwrap().engines_installed.contains(&engine);
    let disk_needed = download_gb + if needs_convert { f.size_gb * 0.3 } else { 0.0 } + if installed { 0.0 } else { emb as f64 / 1024.0 };
    let letter = root.chars().next().unwrap_or('D').to_ascii_uppercase();
    let free = crate::mock::plan_free_gb(&root, &m.fail_mode());
    let mut problems: Vec<Value> = vec![];
    // `free_gb` is null when the folder cannot be read (the real backend's #289 rule) and the plan carries no disk
    // problem for a figure nobody measured: unknown is shown as unknown, never as room to start on.
    if let Some(free) = free.filter(|f| *f < disk_needed * 1.05) {
        problems.push(mp(Code::PlanDiskLow, &[("drive", json!(letter.to_string())), ("free", json!((free * 1e9) as u64)), ("needed", json!((disk_needed * 1e9) as u64))]));
    }
    let id = m.next_id("plan");
    let pj = json!({
        "id": id, "repo": req.repo, "name": c.name, "file": f.name, "quant": f.quant, "engine": engine, "engine_name": ename,
        "library_root": root, "downloads": downloads, "download_gb": download_gb, "reuse_gb": reuse_gb, "disk_needed_gb": disk_needed,
        "source_order": m.inner.lock().unwrap().settings["source_order"].clone(), "source_plan": m.inner.lock().unwrap().settings["source_plan"].clone(),
        "free_gb": free, "ok": problems.is_empty(), "problems": problems, "needs_convert": needs_convert, "verdict": f.verdict,
        "engine_install": { "needed": !installed, "label": elabel, "size_mb": emb },
        "steps": [
            { "key": "check", "label_key": "prepare.step.check", "detail": mj(Code::PlanStepCheck) },
            { "key": "download", "label_key": "prepare.step.download", "detail": if have { mj(Code::PlanStepDlReuse) } else { mp(Code::PlanStepDownload, &[("size", json!((download_gb * 1e9) as u64))]) } },
            { "key": "convert", "label_key": "prepare.step.convert", "detail": if needs_convert { mp(Code::PlanStepConvertWrite, &[("approx", json!(true)), ("size", json!((f.size_gb * 0.3 * 1e9) as u64)), ("path", json!(root))]) } else { mj(Code::PlanStepNoConvert) } },
            { "key": "launch", "label_key": "prepare.step.launch", "detail": mj(Code::PlanStepLaunch) }
        ]
    });
    m.inner.lock().unwrap().plans.insert(id.clone(), Plan { id, repo: req.repo, file: f.name, engine, library_root: root, json: pj.clone() });
    Ok(pj)
}

#[derive(Deserialize)]
pub struct RunReq {
    plan_id: String,
    #[serde(default)]
    mode: String,
}

fn spawn_prepare(app: AppHandle, m: &Arc<Mock>, plan_id: &str, mode: &str) -> R<String> {
    let plan = m.inner.lock().unwrap().plans.get(plan_id).cloned().ok_or_else(|| err(Code::PlanExpired, &[]))?;
    // The demo's start guard: the disk that holds the plan's folder must be there. The real start refuses a plan whose
    // folder is gone (`plan_root_gone`, asked before a task exists); the demo writes no files, so it asks the question its
    // simulated disks can answer (`mock::root_usable`), not `is_dir` on a folder it never makes, and never free space.
    // Without this the demo walked a run into a missing disk to "done" (the false success #289 left open).
    if !crate::mock::root_usable(&plan.library_root) {
        return Err(err(Code::PlanRootGone, &[("path", json!(plan.library_root.clone()))]));
    }
    let task = m.next_id("task");
    let ctl = Arc::new(TaskCtl::default());
    // The run a reloaded page binds to again (issue #130), shaped like the real backend's `task_active` answer. The
    // steps below are filled from the `task://progress` events in `run::ev`.
    m.inner.lock().unwrap().runs.insert(
        task.clone(),
        json!({
            "task_id": task, "kind": "prepare", "mode": mode, "plan": plan.json, "repo": plan.repo,
            "revision": "", "engine": plan.engine, "library_root": plan.library_root,
            "target_files": plan.json["downloads"], "started_ms": now_ms(),
            "paused": false, "can_pause": false, "can_resume": false, "can_cancel": true,
            "progress": {}, "steps": {},
        }),
    );
    m.inner.lock().unwrap().tasks.insert(task.clone(), ctl.clone());
    let (mm, t, mode) = (m.clone(), task.clone(), mode.to_string());
    tauri::async_runtime::spawn(async move { run::run_prepare(app, mm, t, plan, mode, ctl).await });
    Ok(task)
}

#[tauri::command]
pub fn prepare_run(app: AppHandle, m: M<'_>, req: RunReq) -> R<String> {
    let mode = if req.mode.is_empty() { "prepare_and_start" } else { &req.mode };
    spawn_prepare(app, &m, &req.plan_id, mode)
}

/// The mock has no library and no pack: the button is never offered (the mock plan carries no `native_pack`).
#[tauri::command]
pub fn basalt_pack_run(_app: AppHandle, _m: M<'_>, _req: RunReq) -> R<String> {
    Err(err(Code::PlanExpired, &[]))
}

#[tauri::command]
pub fn download_start(app: AppHandle, m: M<'_>, req: PlanReq) -> R<Value> {
    let plan = prepare_plan(m.clone(), req)?;
    let id = plan["id"].as_str().unwrap().to_string();
    let task = spawn_prepare(app, &m, &id, "download_only")?;
    Ok(json!({ "task_id": task, "plan": plan }))
}

#[derive(Deserialize)]
pub struct PathReq {
    path: String,
}

#[derive(Deserialize)]
pub struct TaskReq {
    task_id: String,
    #[serde(default)]
    paused: bool,
}

#[tauri::command]
pub fn download_pause(m: M<'_>, req: TaskReq) -> R<()> {
    let g = m.inner.lock().unwrap();
    let t = g.tasks.get(&req.task_id).ok_or_else(|| err(Code::NoSuchTask, &[]))?;
    t.paused.store(req.paused, std::sync::atomic::Ordering::SeqCst);
    Ok(())
}

#[tauri::command]
pub fn download_cancel(m: M<'_>, req: TaskReq) -> R<()> {
    let g = m.inner.lock().unwrap();
    let t = g.tasks.get(&req.task_id).ok_or_else(|| err(Code::NoSuchTask, &[]))?;
    t.cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
    t.paused.store(false, std::sync::atomic::Ordering::SeqCst);
    Ok(())
}

/// The prepare runs still going, with their latest progress (issue #130): the demo backend's `task_active`. The real
/// backend also lists `.part.json` leftovers; the mock has no downloads folder, so its `partials` stay empty.
#[tauri::command]
pub fn task_active(m: M<'_>) -> Value {
    let g = m.inner.lock().unwrap();
    let mut tasks: Vec<Value> = g.runs.values().cloned().collect();
    for t in &mut tasks {
        let id = t["task_id"].as_str().unwrap_or("").to_string();
        let (paused, cancelled) = g.tasks.get(&id).map(|c| {
            (c.paused.load(std::sync::atomic::Ordering::SeqCst), c.cancelled.load(std::sync::atomic::Ordering::SeqCst))
        }).unwrap_or((false, false));
        let state = t["steps"]["download"]["state"].as_str().unwrap_or("").to_string();
        t["paused"] = json!(paused);
        t["can_pause"] = json!(state == "running" && !paused);
        t["can_resume"] = json!(state == "paused");
        t["can_cancel"] = json!(!cancelled);
        t["progress"] = t["steps"]["download"].clone();
    }
    tasks.sort_by_key(|t| std::cmp::Reverse(t["started_ms"].as_u64().unwrap_or(0)));
    json!({ "tasks": tasks, "partials": [] })
}

#[tauri::command]
pub fn engine_list(m: M<'_>) -> Value {
    let inst = m.inner.lock().unwrap().engines_installed.clone();
    let mk = |id: &str, role: &str, note: Value| {
        let (name, label, mb, conv) = engine_label(id);
        json!({ "id": id, "name": name, "role": role, "note": note, "build": label, "size_mb": mb, "needs_convert": conv, "installed": inst.contains(id) })
    };
    let found = m.inner.lock().unwrap().found.clone();
    let found_of = |id: &str| -> Vec<Value> { found.iter().filter(|f| f["engine"] == id).cloned().collect() };
    json!([
        mk("llama_cpp", "general", mj(Code::EngineNoteLlama)),
        mk("strata", "specialist", mj(Code::EngineNoteStrata)),
        mk("polystrata", "specialist", mj(Code::EngineNotePolystrata)),
        mk("basalt", "specialist", mj(Code::EngineNoteBasalt))
    ]
    .into_iter()
    .map(|mut v| { let id = v["id"].as_str().unwrap_or_default().to_string(); v["found"] = json!(found_of(&id)); v })
    .collect::<Vec<_>>())
}

#[tauri::command]
pub fn engine_preview_description(req: crate::custom_engine_preview::CustomEnginePreviewReq) -> R<Value> {
    crate::custom_engine_preview::preview_description(req).map_err(|error| error.to_string())
}

#[tauri::command]
pub fn engine_scan_list(m: M<'_>) -> Value {
    let i = m.inner.lock().unwrap();
    json!({ "folders": i.scan_dirs, "env": [] })
}

#[tauri::command]
pub fn engine_scan_add(m: M<'_>, req: PathReq) -> R<Value> {
    let mut i = m.inner.lock().unwrap();
    let added = !i.scan_dirs.iter().any(|d| d.eq_ignore_ascii_case(&req.path));
    if added {
        i.scan_dirs.push(req.path);
    }
    Ok(json!({ "folders": i.scan_dirs, "added": added }))
}

#[tauri::command]
pub fn engine_scan_remove(m: M<'_>, req: PathReq) -> R<Value> {
    let mut i = m.inner.lock().unwrap();
    let before = i.scan_dirs.len();
    i.scan_dirs.retain(|d| !d.eq_ignore_ascii_case(&req.path));
    Ok(json!({ "folders": i.scan_dirs, "removed": i.scan_dirs.len() != before }))
}

#[derive(Deserialize)]
pub struct FoundReq {
    engine: String,
    root: String,
}

/// In the mock backend a found build always passes its start-up test: the real test runs the program.
#[tauri::command]
pub fn engine_use_found(m: M<'_>, req: FoundReq) -> R<Value> {
    let mut i = m.inner.lock().unwrap();
    i.engines_installed.insert(req.engine.clone());
    let version = i.found.iter().find(|f| f["root"] == req.root && f["engine"] == req.engine).and_then(|f| f["version"].as_str()).unwrap_or("b0").to_string();
    Ok(json!({ "ok": true, "build": { "engine": req.engine, "version": version, "dir": version }, "smoke": { "passed": true, "steps": [] } }))
}

#[derive(Deserialize)]
pub struct EngineReq {
    engine: String,
}

#[tauri::command]
pub fn engine_install(app: AppHandle, m: M<'_>, req: EngineReq) -> String {
    let task = m.next_id("engine");
    let (mm, t, e) = (m.inner().clone(), task.clone(), req.engine);
    tauri::async_runtime::spawn(async move {
        let (_, label, _, _) = engine_label(&e);
        for i in 0..=10 {
            let _ = app.emit("task://progress", json!({ "task_id": t, "kind": "engine", "step": "download", "state": "running", "pct": i as f64 / 10.0, "message": mp(Code::PrepInstallingEngine, &[("detail", json!(label))]) }));
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        }
        mm.inner.lock().unwrap().engines_installed.insert(e.clone());
        mm.log(&app, "info", "engines", format!("Installed {label}"));
        let _ = app.emit("task://progress", json!({ "task_id": t, "kind": "engine", "step": "download", "state": "done", "pct": 1.0, "message": mj(Code::ProgressInstallDone) }));
    });
    task
}

#[derive(Deserialize)]
pub struct StartReq {
    repo: String,
    file: String,
    engine: String,
    #[serde(default)]
    preset: Value,
}

#[tauri::command]
pub fn instance_start(app: AppHandle, m: M<'_>, req: StartReq) -> R<()> {
    if req.repo.is_empty() {
        return Err(err(Code::NoModelChosen, &[]));
    }
    let mm = m.inner().clone();
    tauri::async_runtime::spawn(async move {
        let _ = run::start_instance(&app, &mm, &req.repo, &req.file, &req.engine, req.preset).await;
    });
    Ok(())
}

/// Switch models while one runs (issue #163): the demo backend's start already stops the running instance, and the
/// page sees the same `instance://state` events, so the Switch action can be walked through without a real engine.
#[tauri::command]
pub fn instance_switch(app: AppHandle, m: M<'_>, req: StartReq) -> R<()> {
    if req.repo.is_empty() {
        return Err(err(Code::NoModelChosen, &[]));
    }
    let mm = m.inner().clone();
    tauri::async_runtime::spawn(async move {
        let _ = run::start_instance(&app, &mm, &req.repo, &req.file, &req.engine, req.preset).await;
    });
    Ok(())
}

#[tauri::command]
pub fn instance_stop(app: AppHandle, m: M<'_>) {
    let mm = m.inner().clone();
    tauri::async_runtime::spawn(async move { run::stop_instance(&app, &mm).await });
}

#[tauri::command]
pub fn instance_status(m: M<'_>) -> Value {
    let i = m.inner.lock().unwrap().instance.clone();
    json!({ "instance": i, "launch_spec": if i.state == "stopped" { Value::Null } else { json!(format!("{}.exe -m \"{}\" -c {} --host 127.0.0.1 --port {}", if i.engine == "llama_cpp" { "llama-server" } else { &i.engine }, i.file, i.ctx, i.port)) } })
}

#[tauri::command]
pub fn gateway_status(m: M<'_>) -> Value {
    let g = m.inner.lock().unwrap();
    json!({ "mock": true, "listening": g.gateway_error.is_none(), "address": format!("127.0.0.1:{}", g.settings["gateway_port"]), "base_url": format!("http://127.0.0.1:{}/v1", g.settings["gateway_port"]), "error": g.gateway_error, "requests": g.requests, "active_model": if g.instance.state == "running" { json!(g.instance.name) } else { Value::Null } })
}

#[tauri::command]
pub fn remote_status(m: M<'_>) -> Value {
    let g = m.inner.lock().unwrap();
    let port = g.settings["gateway_port"].as_u64().unwrap_or(17870);
    let listening = g.gateway_error.is_none();
    json!({
        "enabled": false,
        "management_remote": false,
        "listen": "127.0.0.1",
        "port": port,
        "bound": format!("127.0.0.1:{port}"),
        "live_remote": false,
        "listening": listening,
        "remote_refused": false,
        "survives_restart": false,
        "host_up": true,
        "has_access_key": false,
        "has_management_key": false,
        "addresses": [],
        "urls": [],
        "loopback_url": format!("http://127.0.0.1:{port}/v1"),
        "lan": { "enabled": false, "require_key": false },
        "admin_urls": [],
        "admin_url": format!("http://127.0.0.1:{port}/admin"),
        "clients": [],
    })
}

#[tauri::command]
pub fn metrics_history(_req: Value) -> Value {
    json!({ "available": false })
}

#[tauri::command]
pub fn settings_get(m: M<'_>) -> Value {
    settings_view(&m.inner.lock().unwrap().settings.clone())
}

/// The settings as the page reads them: the stored object plus the fields the backend computes for it (the storage
/// card's roots with their active flag and free space, the move slot, the plan the download walks, the effective
/// language). `settings_get` answers it, and `settings_set` answers it too — the real backend answers a patch with
/// `get(app)`, and every screen takes a saved answer as its copy of the settings (`S.settings = await
/// api.setSettings(...)`). A field only a read adds would otherwise disappear from the page after any save.
fn settings_view(s: &Value) -> Value {
    let mut out = s.clone();
    out["ui_language_effective"] = json!(crate::i18n::lang());
    out["library_roots_info"] = roots_info(&out);
    out["library_move"] = Value::Null;
    // The plan the download would walk, worked out from the order the screen shows, so a demo reorder reads back the
    // way the real settings file's `source_plan` does (0.1.8 network card).
    out["source_plan"] = source_plan_of(&out);
    out
}

/// The demo backend's `Settings::source_plan`: the chosen order over the two base lists, the official ModelScope base
/// standing in when the order names ModelScope and none was configured.
fn source_plan_of(s: &Value) -> Value {
    let order = s["source_order"].as_str().unwrap_or("huggingface_only");
    let kinds: &[&str] = match order {
        "huggingface_first" => &["huggingface", "modelscope"],
        "modelscope_first" => &["modelscope", "huggingface"],
        "modelscope_only" => &["modelscope"],
        _ => &["huggingface"],
    };
    let list = |k: &str| -> Vec<String> {
        s[k].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default()
    };
    let hf = list("endpoints");
    let mut ms = list("modelscope_endpoints");
    if ms.is_empty() {
        ms = vec!["https://modelscope.cn".into()];
    }
    let mut out = Vec::new();
    for k in kinds {
        let bases = if *k == "modelscope" { &ms } else { &hf };
        for e in bases {
            out.push(json!({ "kind": k, "endpoint": e }));
        }
    }
    Value::Array(out)
}

/// The demo backend's settings as the real `Settings`, so the network check's recommendation is the real rule's.
fn demo_settings(s: &Value) -> plinth_runtime::Settings {
    let mut st = plinth_runtime::Settings::default();
    let list = |k: &str| -> Option<Vec<String>> {
        s[k].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
    };
    if let Some(v) = list("endpoints") {
        st.endpoints = v;
    }
    if let Some(v) = list("modelscope_endpoints") {
        st.modelscope_endpoints = v;
    }
    if let Some(v) = list("github_mirrors") {
        st.github_mirrors = v;
    }
    st.source_order = plinth_runtime::download::source::SourceOrder::parse(s["source_order"].as_str().unwrap_or(""));
    st.network_source = plinth_runtime::netdiag::NetworkSource::parse(s["network_source"].as_str().unwrap_or(""));
    st
}

/// The reachability profile the demo check answers with: `ok` (every source answers), `offline` (none does), else
/// the China profile of `docs/network-audit-china-no-vpn.md` — Hugging Face direct, `github.com`, the checksum API and
/// `latest.json` blocked, while hf-mirror, ModelScope, the GitHub mirror and the Pages download page answer. Fixture
/// data, named as such on the screen: no request leaves the demo backend.
fn demo_net_profile() -> &'static str {
    match std::env::var("PLINTH_MOCK_NET").as_deref() {
        Ok("ok") => "ok",
        Ok("offline") => "offline",
        Ok("modelscope") => "modelscope",
        _ => "blocked_github",
    }
}

/// A row's name: the host of an address (`https://gh-proxy.com` -> `gh-proxy.com`), as the real backend names it.
fn net_host(url: &str) -> String {
    url.trim().trim_start_matches("https://").trim_start_matches("http://").split('/').next().unwrap_or(url).to_string()
}

fn demo_probe(group: &str, kind: Option<&str>, name: &str, url: &str, ok: bool, status: u16, ms: u64) -> plinth_runtime::netdiag::SourceProbe {
    use plinth_runtime::netdiag::{ProbeState, SourceGroup, SourceProbe};
    let g = match group {
        "engine" => SourceGroup::Engine,
        "update" => SourceGroup::Update,
        _ => SourceGroup::Model,
    };
    let st = if ok { ProbeState::Ok } else { ProbeState::Blocked };
    let mut row = SourceProbe::new(g, name, url, st);
    if ok {
        row = row.with_status(status, ms);
    } else {
        row.elapsed_ms = 4000;
    }
    match kind {
        Some("modelscope") => row.with_kind(plinth_runtime::download::source::SourceKind::ModelScope),
        Some("huggingface") => row.with_kind(plinth_runtime::download::source::SourceKind::HuggingFace),
        _ => row,
    }
}

/// `network_diagnose` of the demo backend (0.1.8 network UX): the same shape the real one answers, from fixtures. The
/// profile is chosen by `PLINTH_MOCK_NET` (`ok`, `offline`, or the blocked-GitHub default) so the proof can walk all
/// three states. Every number is fiction; the recommendation is the real rule (`plinth_runtime::netdiag::recommend`).
#[tauri::command]
pub fn network_diagnose(m: M<'_>, req: Option<Value>) -> Value {
    use plinth_runtime::netdiag::ProbeReport;
    let s = m.inner.lock().unwrap().settings.clone();
    let settings = demo_settings(&s);
    let profile = demo_net_profile();
    let all_ok = profile == "ok";
    let offline = profile == "offline";
    // The modelscope profile is "both Hugging Face bases are out of reach, ModelScope answers": the one that makes the
    // check suggest an order (`modelscope_first`) instead of keeping the default.
    let ms_only = profile == "modelscope";
    let timeout = req.as_ref().and_then(|r| r.get("timeout_ms")).and_then(|v| v.as_u64()).unwrap_or(4000).clamp(800, 15000);
    let groups: Vec<String> = req
        .as_ref()
        .and_then(|r| r.get("groups"))
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let want = |g: &str| groups.is_empty() || groups.iter().any(|x| x == g);

    let mut probes = Vec::new();
    if want("model") {
        for base in &settings.endpoints {
            let direct = base.contains("huggingface.co");
            let ok = all_ok || (!offline && !ms_only && !direct);
            probes.push(demo_probe("model", Some("huggingface"), &net_host(base), base, ok, 200, 180));
        }
        let ms = if settings.modelscope_endpoints.is_empty() { vec!["https://modelscope.cn".to_string()] } else { settings.modelscope_endpoints.clone() };
        for base in &ms {
            probes.push(demo_probe("model", Some("modelscope"), &net_host(base), base, !offline, 200, 240));
        }
    }
    if want("engine") {
        if !offline {
            probes.push(demo_probe("engine", None, "api.github.com", "https://api.github.com", all_ok, 200, 320));
            probes.push(demo_probe("engine", None, "github.com", "https://github.com/Scorp1o117/plinth/releases/latest", all_ok, 200, 410));
            for mirror in &settings.github_mirrors {
                probes.push(demo_probe("engine", None, &net_host(mirror), mirror, true, 200, 900));
            }
        } else {
            probes.push(demo_probe("engine", None, "api.github.com", "https://api.github.com", false, 0, 0));
            probes.push(demo_probe("engine", None, "github.com", "https://github.com/Scorp1o117/plinth/releases/latest", false, 0, 0));
            for mirror in &settings.github_mirrors {
                probes.push(demo_probe("engine", None, &net_host(mirror), mirror, false, 0, 0));
            }
        }
    }
    if want("update") {
        // The two manifest sources of the real channel (0.1.8 P0-A): the GitHub release asset and the signed copy on
        // Pages. A manifest row is JSON-shaped in the real backend; the demo answers the same states either way.
        probes.push(demo_probe("update", None, "github.com", "https://github.com/Scorp1o117/plinth/releases/latest/download/latest.json", all_ok, 200, 260));
        probes.push(demo_probe("update", None, "plinth.sc117.org", "https://plinth.sc117.org/updates/latest.json", all_ok, 200, 210));
    }

    let recommendation = plinth_runtime::netdiag::recommend(&settings, &probes);
    let report = ProbeReport { checked_at_ms: now_ms(), timeout_ms: timeout, probes, recommendation };
    json!({ "report": report, "network_source": settings.network_source, "source": "mock" })
}

/// The known roots of the demo backend, shaped like the real `Settings → Storage` card reads them (issue #125).
fn roots_info(s: &Value) -> Value {
    let active = s["library_root"].as_str().unwrap_or("");
    let roots: Vec<String> = s["library_roots"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
    Value::Array(
        roots
            .iter()
            .map(|r| {
                let exists = Path::new(r).is_dir();
                let resolved = std::fs::canonicalize(r)
                    .map(|c| {
                        let s = c.to_string_lossy().into_owned();
                        s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
                    })
                    .unwrap_or_else(|_| r.clone());
                let (free, total) = if exists {
                    (fs4::available_space(Path::new(r)).unwrap_or(0), fs4::total_space(Path::new(r)).unwrap_or(0))
                } else {
                    (0, 0)
                };
                json!({ "path": r, "resolved": resolved, "active": r.eq_ignore_ascii_case(active), "exists": exists, "free_bytes": free, "total_bytes": total })
            })
            .collect(),
    )
}

/// `Settings → Storage`: add a folder to the known roots without switching to it. The demo backend creates it, so the
/// card can show a real free-space figure the way the real one does.
#[tauri::command]
pub fn library_root_add(m: M<'_>, req: LibPathReq) -> Value {
    let p = req.path.trim().to_string();
    if !p.is_empty() {
        let _ = std::fs::create_dir_all(&p);
    }
    add_root(&m, &p);
    m.save_settings();
    settings_get(m)
}

/// Take a known folder out of the demo list (issue #292). The demo backend only edits the list: a folder picked by
/// mistake goes out of it, and nothing on the disk is created, moved or removed. As in the real backend, the folder in
/// use is refused with `lib_root_in_use`, so the UI walkthrough can exercise the refusal too.
#[tauri::command]
pub fn library_root_forget(m: M<'_>, req: LibPathReq) -> R<Value> {
    let changed = {
        let mut g = m.inner.lock().unwrap();
        forget_mock_root(&mut g.settings, &req.path)?
    };
    if changed {
        m.save_settings();
    }
    Ok(settings_get(m))
}

/// Return the demo settings to Plinth's automatic folder choice (issue #292 review): clear the explicit flag, leaving
/// the folder and the known list alone. Returns whether anything changed.
fn automatic_mock(settings: &mut Value) -> bool {
    let was = settings["library_root_chosen"].as_bool().unwrap_or(false);
    settings["library_root_chosen"] = json!(false);
    was
}

/// Return to the automatic folder choice in the demo backend (issue #292 review). Like the real backend, only the
/// choice flag changes: the folder and its files are never touched.
#[tauri::command]
pub fn library_root_automatic(m: M<'_>) -> Value {
    let changed = {
        let mut g = m.inner.lock().unwrap();
        automatic_mock(&mut g.settings)
    };
    if changed {
        m.save_settings();
    }
    settings_get(m)
}

/// One folder however it is spelled for the demo settings (Windows case, `/` or a trailing separator). Empty names
/// nothing and matches nothing.
fn mock_root_key(p: &str) -> String {
    p.trim().replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase()
}

fn same_mock_root(a: &str, b: &str) -> bool {
    let (a, b) = (mock_root_key(a), mock_root_key(b));
    !a.is_empty() && a == b
}

/// Apply "remove from the list" to the demo settings value: refuse the folder in use, drop every spelling of any other
/// named folder, and report whether the list changed. Nothing on disk is read or written here.
fn forget_mock_root(settings: &mut Value, path: &str) -> R<bool> {
    let p = path.trim();
    if p.is_empty() {
        return Ok(false);
    }
    if same_mock_root(settings["library_root"].as_str().unwrap_or(""), p) {
        return Err(err(Code::LibRootInUse, &[]));
    }
    let mut changed = false;
    if let Some(roots) = settings["library_roots"].as_array_mut() {
        let before = roots.len();
        roots.retain(|v| v.as_str().is_none_or(|r| !same_mock_root(r, p)));
        changed = roots.len() != before;
    }
    Ok(changed)
}

/// What the demo backend would move: its own list of models, and the free space of the folder the person picked.
#[tauri::command]
pub fn library_root_plan(m: M<'_>, req: LibPathReq) -> Value {
    let g = m.inner.lock().unwrap();
    let files: u64 = g.library.iter().map(|l| l.files.len() as u64).sum();
    let bytes: u64 = g.library.iter().map(|l| (l.size_gb * 1e9) as u64).sum();
    let probe = Path::new(req.path.trim());
    let free = if probe.exists() { fs4::available_space(probe).unwrap_or(0) } else { 0 };
    json!({
        "source": g.settings["library_root"], "target": req.path.trim(), "dirs": ["store", "models", "engines", "derived", "runs", "downloads"],
        "files": files, "bytes": bytes, "free_bytes": free, "same_volume": false, "fits": free >= bytes,
        // The demo backend has no live tasks, no partial downloads and no in-place imports to name (issue #125).
        "writing": [], "writers": 0, "parts": [], "external": []
    })
}

/// Make a known root active, or (mode `move`) switch to it after a move the demo backend does not really do: it sends the
/// same done event the real one sends, so the card's states can be walked. Picking the folder already in use changes
/// nothing (as in the real backend), so it cannot pin Plinth's automatic folder without "Keep this folder".
#[tauri::command]
pub fn library_root_activate(app: AppHandle, m: M<'_>, req: LibActivateReq) -> Value {
    let p = req.path.trim().to_string();
    let same = {
        let g = m.inner.lock().unwrap();
        same_mock_root(g.settings["library_root"].as_str().unwrap_or(""), &p)
    };
    if !same {
        let _ = std::fs::create_dir_all(&p);
        add_root(&m, &p);
        let mut g = m.inner.lock().unwrap();
        g.settings["library_root"] = json!(p);
        g.settings["library_root_chosen"] = json!(true);
        drop(g);
        m.save_settings();
    }
    let moved = req.mode == "move";
    if moved {
        let _ = app.emit("library://move", json!({ "state": "done", "pct": 1.0, "files_done": 0, "files_total": 0, "bytes_done": 0, "bytes_total": 0, "label": "" }));
    }
    json!({ "settings": settings_get(m), "move": if moved { json!({ "state": "done", "pct": 1.0 }) } else { Value::Null } })
}

/// Keep the demo folder as the person's explicit choice (issue #292 review): the same-folder pick no longer pins it, so
/// "Keep this folder" marks the current folder chosen without touching a file.
#[tauri::command]
pub fn library_root_keep(m: M<'_>) -> Value {
    let p = {
        let mut g = m.inner.lock().unwrap();
        g.settings["library_root_chosen"] = json!(true);
        g.settings["library_root"].as_str().unwrap_or("").to_string()
    };
    if !p.is_empty() {
        let _ = std::fs::create_dir_all(&p);
    }
    m.save_settings();
    settings_get(m)
}

fn add_root(m: &M<'_>, p: &str) {
    if p.is_empty() {
        return;
    }
    let mut g = m.inner.lock().unwrap();
    let mut roots = g.settings["library_roots"].as_array().cloned().unwrap_or_default();
    if !roots.iter().any(|v| v.as_str().is_some_and(|r| r.eq_ignore_ascii_case(p))) {
        roots.push(json!(p));
    }
    g.settings["library_roots"] = Value::Array(roots);
}

#[tauri::command]
pub fn library_move_cancel() -> Value {
    Value::Null
}

#[tauri::command]
pub fn library_move_status() -> Value {
    Value::Null
}

#[derive(Deserialize)]
pub struct LibPathReq {
    path: String,
}

#[derive(Deserialize)]
pub struct LibActivateReq {
    path: String,
    #[serde(default)]
    mode: String,
}

fn merge(a: &mut Value, b: &Value) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for (k, v) in y {
                merge(x.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (a, b) => *a = b.clone(),
    }
}

#[derive(Deserialize)]
pub struct SettingsReq {
    patch: Value,
}

fn present_option<'de, D>(de: D) -> Result<Option<Option<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Some(Option::<String>::deserialize(de)?))
}

#[derive(Deserialize)]
pub struct ModelSettingsReq {
    model: String,
    #[serde(default, deserialize_with = "present_option")]
    ple_gguf: Option<Option<String>>,
}

/// Save (or clear, with null) the PLE table file the person chose for a model (issue #62).
#[tauri::command]
pub fn model_settings_set(_app: AppHandle, _m: M<'_>, _req: ModelSettingsReq) -> Value {
    json!({ "ok": true })
}

#[tauri::command]
pub fn settings_set(app: AppHandle, m: M<'_>, req: SettingsReq) -> Value {
    let lang_changed = req.patch.get("ui_language").is_some();
    let out = {
        let mut g = m.inner.lock().unwrap();
        let s = patched_settings(g.settings.clone(), &req);
        g.settings = s.clone();
        // What is stored and what the page reads back are the same settings: the answer carries the fields a read adds
        // (see `settings_view`), as the real backend answers a patch with `get(app)`.
        settings_view(&s)
    };
    m.save_settings();
    let mut out = out;
    if lang_changed {
        crate::i18n::set_from_setting(out["ui_language"].as_str().unwrap_or("system"));
        crate::refresh_tray_menu(&app);
        m.emit_instance(&app);
    }
    out["ui_language_effective"] = json!(crate::i18n::lang());
    out
}

/// The settings a patch makes: the stored object with the secret flags, the merged patch, the person's own network
/// order (0.1.8 network card) and the active library root (issue #125). Saving it and answering with it are
/// `settings_set`'s.
fn patched_settings(mut s: Value, req: &SettingsReq) -> Value {
    // like the real backend: the Hugging Face token is never kept as a value, only whether there is one
    let mut patch = req.patch.clone();
    if let Value::Object(m) = &mut patch {
        for k in ["hf_token", "token"] {
            if let Some(v) = m.remove(k) {
                s["token_set"] = Value::Bool(v.as_str().map(|t| !t.trim().is_empty()).unwrap_or(false));
            }
        }
        if let Some(v) = m.remove("modelscope_token") {
            s["modelscope_token_set"] = Value::Bool(v.as_str().map(|t| !t.trim().is_empty()).unwrap_or(false));
        }
    }
    merge(&mut s, &patch);
    // A reordered list is the person's own choice, as in the real backend (0.1.8 network card).
    let source_touched = ["endpoints", "modelscope_endpoints", "github_mirrors", "source_order"]
        .iter()
        .any(|k| req.patch.get(*k).is_some());
    let source_given = req.patch.get("network_source").is_some();
    if source_touched && !source_given {
        s["network_source"] = json!("manual");
        s["smart_source"] = json!(false);
    }
    // A library path set from another screen (onboarding, Prepare) is the active root and one of the known roots,
    // exactly as the real settings file records it (issue #125).
    if let Some(root) = patch.get("library_root").and_then(|v| v.as_str()).map(str::to_string) {
        let mut roots = s["library_roots"].as_array().cloned().unwrap_or_default();
        if !roots.iter().any(|v| v.as_str().is_some_and(|r| r.eq_ignore_ascii_case(&root))) {
            roots.push(json!(root));
        }
        s["library_roots"] = Value::Array(roots);
        s["library_root_chosen"] = json!(true);
    }
    s
}

#[derive(Deserialize)]
pub struct TailReq {
    #[serde(default)]
    n: usize,
}

// ---- App updates (issue #79): the demo backend answers from its own update slot when a proof sets one,
// so the top-right badge and its panel can be walked without a real update server. Never polled.
#[tauri::command]
pub fn update_status(m: M<'_>) -> Value {
    let g = m.inner.lock().unwrap();
    if let Some(u) = &g.update { return u.clone(); }
    json!({ "state": "idle", "current": g.settings["version"], "mode": g.settings["update_mode"], "endpoint": g.settings["update_endpoint"], "source_configured": true, "key_configured": true, "pending": Value::Null })
}

#[derive(Deserialize)]
pub struct UpdateCheckReq {
    #[serde(default)]
    manual: bool,
}

#[tauri::command]
pub async fn update_check(_m: M<'_>, _req: UpdateCheckReq) -> R<Value> {
    Ok(json!({ "state": "idle" }))
}

#[derive(Deserialize)]
pub struct UpdateDownloadReq {
    #[serde(default)]
    install: bool,
}

#[tauri::command]
pub async fn update_download(app: AppHandle, m: M<'_>, req: UpdateDownloadReq) -> R<Value> {
    let u = { let g = m.inner.lock().unwrap(); g.update.clone() };
    let u = u.unwrap_or_else(|| json!({ "state": "available", "version": "0.1.5" }));
    if req.install {
        m.inner.lock().unwrap().update = Some(json!({ "state": "installing", "version": u["version"], "current": m.inner.lock().unwrap().settings["version"], "pending": Value::Null }));
        let _ = app.emit("update://state", m.inner.lock().unwrap().update.clone().unwrap());
        Ok(json!({ "installing": true }))
    } else {
        let cur = m.inner.lock().unwrap().settings["version"].clone();
        let ready = json!({ "state": "ready", "version": u["version"], "current": cur, "pending": { "version": u["version"], "notes": u["notes"], "release_url": u["release_url"] } });
        m.inner.lock().unwrap().update = Some(ready.clone());
        let _ = app.emit("update://state", ready);
        Ok(json!({ "pending": true, "version": u["version"] }))
    }
}

#[tauri::command]
pub fn logs_tail(m: M<'_>, req: TailReq) -> Vec<crate::mock::LogLine> {
    let g = m.inner.lock().unwrap();
    let n = if req.n == 0 { 200 } else { req.n };
    let skip = g.logs.len().saturating_sub(n);
    g.logs.iter().skip(skip).cloned().collect()
}

#[derive(Deserialize)]
pub struct ChatReq {
    messages: Vec<Value>,
}

#[tauri::command]
pub fn chat_send(app: AppHandle, m: M<'_>, req: ChatReq) -> String {
    let id = m.next_id("chat");
    let prompt = req.messages.iter().rev().find(|x| x["role"] == "user").and_then(|x| x["content"].as_str()).unwrap_or("").to_string();
    let (mm, i) = (m.inner().clone(), id.clone());
    tauri::async_runtime::spawn(async move { run::run_chat(app, mm, i, prompt).await });
    id
}

/// The mock's composer capability (issue #239): the demo instance is a native pack, so the demo page can attach a
/// picture and the walkthrough scripts can stage a composer without a real engine. `mock_vision: false` in the mock's
/// settings answers like a text-only model, which the proofs use for the "switch to a vision model" refusal.
#[tauri::command]
pub fn chat_capabilities(m: M<'_>) -> R<Value> {
    let g = m.inner.lock().unwrap();
    let inst = g.instance.clone();
    let running = inst.state == "running";
    let vision = running && g.settings["mock_vision"] != json!(false);
    let text_only = json!({ "understands_images": false, "turned_off": false, "projector_present": false, "projector_fetchable": false, "kind": "projector", "projector": null });
    Ok(json!({
        "vision": vision,
        "multimodal": if !running { Value::Null } else if vision { json!({ "understands_images": true, "turned_off": false, "projector_present": false, "projector_fetchable": false, "kind": "native_pack", "projector": null }) } else { text_only },
        "model": inst.name,
        "file": inst.file,
    }))
}

#[derive(Deserialize)]
pub struct IdReq {
    id: String,
}

#[tauri::command]
pub fn chat_cancel(m: M<'_>, req: IdReq) {
    m.inner.lock().unwrap().chat_cancel.insert(req.id);
}


// ---- MTP updates (item 112): the mock has no pinned patches, so every file is "not ours" and nothing can be upgraded.
#[derive(Deserialize)]
pub struct MtpPathsReq {
    #[serde(default)]
    paths: Vec<String>,
}

#[tauri::command]
pub fn mtp_status(_m: M<'_>, req: MtpPathsReq) -> R<Value> {
    Ok(json!({ "files": req.paths.iter().map(|p| json!({ "path": p, "state": "not_ours", "dismissed": false, "running": false })).collect::<Vec<_>>() }))
}

#[tauri::command]
pub fn mtp_check(_m: M<'_>, _req: Value) -> R<Value> {
    Err(err(Code::Unsupported, &[("detail", json!("The mock backend has no MTP patches."))]))
}

#[tauri::command]
pub fn mtp_plan(_m: M<'_>, _req: Value) -> R<Value> {
    Ok(json!({ "refused": "The mock backend has no MTP patches." }))
}

#[tauri::command]
pub fn mtp_upgrade(_m: M<'_>, _req: Value) -> R<Value> {
    Err(err(Code::Unsupported, &[("detail", json!("The mock backend has no MTP patches."))]))
}

#[tauri::command]
pub fn mtp_cancel(_m: M<'_>, _req: Value) -> R<()> {
    Ok(())
}

#[tauri::command]
pub fn mtp_not_now(_m: M<'_>, _req: Value) -> R<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{automatic_mock, forget_mock_root, patched_settings, settings_view, SettingsReq};
    use serde_json::json;

    /// Issue #292, demo backend: removing a listed folder drops it from the list, and the folder in use is refused with
    /// the same code the real backend sends; the active entry itself is never removed.
    /// Issue #292 review, demo backend: returning to the automatic folder only clears the explicit flag; the folder,
    /// the known list and its files stay as they are.
    #[test]
    fn returning_the_demo_folder_to_automatic_clears_the_choice_but_keeps_the_folder() {
        let mut s = json!({
            "library_root": r"C:\Plinth",
            "library_roots": [r"C:\Plinth"],
            "library_root_chosen": true,
        });
        assert!(automatic_mock(&mut s));
        assert_eq!(s["library_root_chosen"], json!(false));
        assert_eq!(s["library_root"], json!(r"C:\Plinth"));
        assert_eq!(s["library_roots"], json!([r"C:\Plinth"]));
        assert!(!automatic_mock(&mut s), "already automatic: nothing changes");
    }

    #[test]
    fn forgetting_a_demo_root_keeps_the_folder_in_use_and_refuses_to_remove_it() {
        let mut s = json!({
            "library_root": r"C:\Plinth",
            "library_roots": [r"C:\Plinth", r"E:\Models\Plinth"],
        });
        let refused = forget_mock_root(&mut s, r"c:/plinth/").expect_err("the folder in use cannot be removed");
        assert!(refused.contains("lib_root_in_use"), "the refusal carries its own code: {refused}");
        assert_eq!(s["library_roots"], json!([r"C:\Plinth", r"E:\Models\Plinth"]));
        assert!(forget_mock_root(&mut s, r"E:\Models\Plinth").unwrap());
        assert_eq!(s["library_roots"], json!([r"C:\Plinth"]), "the listed folder leaves and the one in use stays");
        assert_eq!(s["library_root"], json!(r"C:\Plinth"));
        assert!(!forget_mock_root(&mut s, r"E:\Models\Plinth").unwrap(), "already forgotten: nothing changes");
        assert!(!forget_mock_root(&mut s, "   ").unwrap(), "an empty path names nothing");
    }

    /// The page takes a saved settings answer as its own copy (`S.settings = await api.setSettings(...)` in every
    /// screen's handler), so the demo must answer a save with what it answers a read, as the real backend answers a
    /// patch with `get(app)`. Before this, saving a location dropped `library_roots_info` from the page's copy, and the
    /// storage card and the cross-library checks lost the roots they read the rows against (#289's observation on the
    /// prepare page: the list, the plan and the run request follow the chosen folder, the page's copy did not).
    #[test]
    fn a_saved_settings_answer_carries_what_a_read_answers_and_names_the_saved_root_active() {
        let stored = json!({
            "library_root": r"I:\Plinth",
            "library_roots": [r"I:\Plinth"],
            "source_order": "huggingface_only",
            "endpoints": ["https://hf-mirror.com"],
        });
        let saved = patched_settings(stored, &SettingsReq { patch: json!({ "library_root": r"E:\Plinth" }) });
        let answer = settings_view(&saved);
        for key in ["ui_language_effective", "library_roots_info", "library_move", "source_plan"] {
            assert!(answer.get(key).is_some(), "a read answers {key}: {answer}");
        }
        assert_eq!(answer["library_root"], json!(r"E:\Plinth"), "the saved folder is the location: {answer}");
        let roots = answer["library_roots_info"].as_array().expect("the storage card's roots");
        assert!(roots.iter().any(|r| r["path"] == json!(r"E:\Plinth") && r["active"] == json!(true)), "the saved folder is the active root: {answer}");
        assert!(!roots.iter().any(|r| r["path"] == json!(r"I:\Plinth") && r["active"] == json!(true)), "the one it had before is not: {answer}");
        assert!(roots.iter().any(|r| r["path"] == json!(r"I:\Plinth")), "a folder chosen earlier stays a known root: {answer}");
    }
}
