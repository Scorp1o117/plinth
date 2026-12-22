//! The `/plinth/v1` routes beyond load, stop and the metrics: model settings, the resource check, the auto-load
//! settings and the speed test. The gateway hands every route it does not know to [`Management::handle`]
//! ([`crate::manage::Management`]); [`HostManager`](crate::manage::HostManager) answers here.
//!
//! | Route | Body or query | Answer |
//! |---|---|---|
//! | `GET /models` | | the library, each model with `auto_load`, `vision`, `mmproj`, `profiles`, `loaded` ... |
//! | `GET /models/settings?model=<id>` | | `{settings, model}` |
//! | `POST /models/settings` | `{model, auto_load?: "allow"\|"deny", mmproj?: {mode: "auto"\|"none"\|"file", file?}, default_profile?: name\|null}` | `{settings, model}` |
//! | `POST /models/profiles` | `{model, profile: {name, engine?, preset?, context?, gpu_layers?, n_cpu_moe?, alias?, embedding?, draft_model?, mtp?, tuning?, extra_args?}}` | `{settings, model}` |
//! | `POST /models/profiles/delete` | `{model, name}` | `{settings, model}` |
//! | `GET /models/params?model=<id>` | | the per-model launch file (`params/<id>.launch.json`), or `exists: false` |
//! | `POST /models/params` | `{model, file, expected?, recover?}` | the file as saved; `409 params_file_conflict` when it changed outside Plinth |
//! | `POST /models/params/reset` | `{model, expected?, recover?}` | removes the file (back to Plinth's defaults) |
//! | `POST /models/params/profile` | `{model, name, file?}` | saves the file's options as a named profile |
//! | `GET /params/catalog?engine=&native=` | | the parameter catalog, grouped and typed |
//! | `GET /models/projectors` | | `{data: [id ...]}` all `mmproj*.gguf` files, for the override |
//! | `POST /models/fit` | `{model, profile?, engine?, preset?, context?, tuning?, extra_args?, embedding?, build?}` | a [`FitReport`](crate::fit::FitReport) |
//! | `GET /autoload`, `POST /autoload` | `{timeout_secs?, idle_unload_minutes?, allow_remote?, switch_on_request?}` | the settings |
//! | `GET /running` | | what is loaded now (engine, build, model, options, who loaded it) or `null` |
//! | `POST /bench`, `POST /bench/cancel` | | the speed test status |
//! | `GET /bench`, `GET /bench/results?model=&engine=&limit=` | | status; completed runs, newest first |
//! | `POST /models/load` | the usual fields plus `profile?` | |
//!
//! Models are named by their library id (`owner/repo/revision/file.gguf`), as `GET /models` lists them.

use plinth_core::msg::Code;
use std::sync::Arc;

use serde_json::{json, Value};

use crate::bench;
use crate::manage::{Inner, ManageError};
use crate::modelmeta::{AutoLoadPolicy, LaunchProfile, MmprojSetting, ModelStore};
use crate::types::{BuildRef, ModelFiles, PresetId, Tuning};

type Reply = Option<Result<(u16, Value), ManageError>>;

fn query_value(query: &str, key: &str) -> Option<String> {
    query.trim_start_matches('?').split('&').find_map(|kv| kv.split_once('=').filter(|(k, _)| *k == key).map(|(_, v)| percent_decode(v)))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    out.push(v);
                    i += 3;
                    continue;
                }
                out.push(b'%');
                i += 1;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn bad(msg: impl Into<String>) -> ManageError {
    ManageError::new(400, Code::InvalidRequest, msg)
}

/// An explicit selected build in a POST body: either `BuildRef::dir_name`/query text or a BuildRef
/// object (`{engine, version, backend}`). A missing/null field means no pin.
fn parse_build_field(engine: crate::types::EngineId, value: &Value) -> Result<Option<BuildRef>, ManageError> {
    if value.is_null() {
        return Ok(None);
    }
    let build = match value {
        Value::String(text) => {
            let text = text.trim();
            let parse = |version: &str, backend: &str| -> Result<BuildRef, ManageError> {
                let backend = parse_backend(backend).ok_or_else(|| bad(format!("unknown backend {backend:?} in build parameter")))?;
                if version.trim().is_empty() {
                    return Err(bad("build version must not be empty"));
                }
                Ok(BuildRef { engine, version: version.to_string(), backend })
            };
            if let Some((version, backend)) = text.split_once(':') {
                parse(version, backend)?
            } else if let Some((version, backend)) = text.split_once('/') {
                parse(version, backend)?
            } else if let Some((version, backend)) = text.rsplit_once('-') {
                parse(version, backend)?
            } else {
                return Err(bad(format!("unknown build {text:?}: expected <version>-<backend> or <version>:<backend>")));
            }
        }
        _ => {
            let build: BuildRef = serde_json::from_value(value.clone())
                .map_err(|e| bad(format!("build is not a version/backend selection: {e}")))?;
            if build.engine != engine {
                return Err(bad(format!("build engine {} does not match {}", build.engine.as_str(), engine.as_str())));
            }
            if build.version.trim().is_empty() {
                return Err(bad("build version must not be empty"));
            }
            build
        }
    };
    Ok(Some(build))
}

fn need_str(body: &Option<Value>, key: &str) -> Result<String, ManageError> {
    body.as_ref()
        .and_then(|b| b.get(key))
        .and_then(Value::as_str)
        .map(String::from)
        .ok_or_else(|| bad(format!("the request needs a \"{key}\" text field")))
}

fn parse_backend(text: &str) -> Option<crate::types::Backend> {
    serde_json::from_value(Value::String(text.to_string())).ok()
}

/// Explicit build selection sent by the parameter screen: `build=<version>-<backend>` (a
/// `BuildRef::dir_name`), `build=<version>/<backend>`, or `build_version` + `build_backend`.
/// The outer `None` means the request named no build; the inner `None` means it named one
/// that cannot be resolved, which must stay unknown instead of falling back to another build.
fn selected_build_from_query(
    lib: &crate::library::Library,
    engine: crate::types::EngineId,
    build: Option<String>,
    version: Option<String>,
    backend: Option<String>,
) -> Option<Option<BuildRef>> {
    if build.is_none() && version.is_none() && backend.is_none() {
        return None;
    }
    let parsed = match (version, backend) {
        (Some(v), Some(b)) => parse_backend(&b).map(|backend| BuildRef { engine, version: v, backend }),
        (None, None) => build.and_then(|value| {
            let installed = crate::engine_build::installed_builds(lib, engine);
            if let Some(found) = installed.iter().find(|b| b.build.dir_name() == value || b.build.version == value) {
                return Some(found.build.clone());
            }
            for sep in ['/', ':'] {
                if let Some((v, b)) = value.split_once(sep) {
                    if let Some(backend) = parse_backend(b) {
                        return Some(BuildRef { engine, version: v.to_string(), backend });
                    }
                }
            }
            value.match_indices('-').rev().find_map(|(at, _)| {
                parse_backend(&value[at + 1..]).map(|backend| BuildRef { engine, version: value[..at].to_string(), backend })
            })
        }),
        _ => None,
    };
    Some(parsed)
}

pub(crate) async fn handle(me: &Arc<Inner>, method: &str, sub: &str, query: &str, body: Option<Value>) -> Reply {
    let r = match (method, sub) {
        ("GET", "/running") => Ok((200, json!({"running": me.host.upgrade().and_then(|h| h.running())}))),
        ("GET", "/models/projectors") => {
            let lib = me.library.clone();
            let l = tokio::task::spawn_blocking(move || crate::manage::list_projectors(&lib)).await.unwrap_or_default();
            Ok((200, json!({"object": "list", "data": l})))
        }
        ("GET", "/models/settings") => match query_value(query, "model") {
            Some(id) => settings_reply(me, &id, None).await,
            None => Err(bad("add ?model=<model id>")),
        },
        ("POST", "/models/settings") => set_settings(me, body).await,
        ("POST", "/models/profiles") => save_profile(me, body).await,
        ("POST", "/models/profiles/delete") => delete_profile(me, body).await,
        ("GET", "/models/params") => match query_value(query, "model") {
            Some(id) => params_reply(me, &id).await,
            None => Err(bad("add ?model=<model id>")),
        },
        ("POST", "/models/params") => change_params(me, body, false).await,
        ("POST", "/models/params/reset") => change_params(me, body, true).await,
        ("POST", "/models/params/profile") => params_as_profile(me, body).await,
        ("GET", "/params/catalog") => {
            let engine = query_value(query, "engine");
            let native = query_value(query, "native").is_some_and(|v| v == "true" || v == "1");
            // `model=<library id>` adds what can be read about that model's launch (the build that would start it and the
            // model's own metadata), so the conversation cache precision is described from the actual build and file. It
            // runs no program of the engine and touches no card; a model that cannot be read gets the engine's own list.
            let model = query_value(query, "model").map(String::from);
            let build = query_value(query, "build");
            let build_version = query_value(query, "build_version");
            let build_backend = query_value(query, "build_backend");
            Ok((200, match engine {
                None => crate::params::catalog_all(),
                Some(e) => {
                    let id: crate::types::EngineId = match e.parse() {
                        Ok(id) => id,
                        Err(e) => return Some(Err(ManageError::new(400, Code::InvalidEngine, e))),
                    };
                    let lib = me.library.clone();
                    let id_for_facts = id;
                    let (facts, selected_build) = tokio::task::spawn_blocking(move || match model {
                        None => (crate::kvsupport::Facts::default(), None),
                        Some(m) => {
                            let requested = selected_build_from_query(&lib, id_for_facts, build, build_version, build_backend);
                            match crate::modelmeta::resolve_launch(&lib, &m, None, false) {
                                Ok(launch) => match crate::types::ModelFiles::open(&launch.model_path) {
                                    Ok(files) => {
                                        // An explicit query selection wins and a miss stays unknown; otherwise
                                        // use the launch's explicit build, else the active installed build (the
                                        // same selection preparation reads), never a different build that merely
                                        // sorts first in a cache miss.
                                        match requested {
                                            Some(None) => (crate::params::facts_for_unresolved(id_for_facts, Some(&files)), None),
                                            Some(Some(build)) => {
                                                let facts = crate::params::facts_for(id_for_facts, &lib, Some(&files), Some(&build));
                                                (facts, Some(build))
                                            }
                                            None => {
                                                let selected = launch.options.build.clone().or_else(|| {
                                                    (id_for_facts == crate::types::EngineId::Ninfer)
                                                        .then(|| crate::engine_build::selected_build(&lib, id_for_facts, None).map(|b| b.build))
                                                        .flatten()
                                                });
                                                (crate::params::facts_for(id_for_facts, &lib, Some(&files), selected.as_ref()), selected)
                                            }
                                        }
                                    }
                                    Err(_) => (crate::kvsupport::Facts::default(), None),
                                },
                                Err(_) => (crate::kvsupport::Facts::default(), None),
                            }
                        }
                    })
                    .await
                    .unwrap_or_default();
                    json!({
                        "schemaVersion": crate::launchfile::SCHEMA_VERSION,
                        "engine": id,
                        "native": native,
                        "owned_flags": crate::types::extra_args::owned_flags(id),
                        "params": crate::params::catalog_with(id, native, &facts),
                        "ninfer_caps": if id == crate::types::EngineId::Ninfer { facts.ninfer.as_ref().map(|n| &n.caps) } else { None },
                        "ninfer_selected_build": if id == crate::types::EngineId::Ninfer { selected_build.map(|b| json!({
                            "version": b.version,
                            "backend": b.backend,
                            "dir": b.dir_name(),
                        })) } else { None },
                    })
                }
            }))
        }
        ("POST", "/models/fit") => fit(me, body).await,
        ("GET", "/autoload") => Ok((200, json!(me.auto_cfg.read().unwrap().clone()))),
        ("POST", "/autoload") => set_autoload(me, body),
        ("GET", "/bench") => Ok((200, me.bench.status())),
        ("POST", "/bench") => match body.as_ref().and_then(|v| v.get("protocol")) {
            None => bench::start(me, false).await.map(|v| (202, v)),
            Some(v) if v == "plinth-bench/v1" => bench::start(me, true).await.map(|v| (202, v)),
            _ => Err(bad("unsupported benchmark protocol")),
        },
        ("POST", "/bench/cancel") => {
            if me.bench.cancel() {
                Ok((200, json!({"cancelling": true})))
            } else {
                Err(ManageError::new(409, Code::NoBenchRunning, "no speed test is running"))
            }
        }
        ("GET", "/bench/results") => {
            let lib = me.library.clone();
            let model = query_value(query, "model");
            let engine = query_value(query, "engine");
            let limit = query_value(query, "limit").and_then(|v| v.parse().ok()).unwrap_or(50usize).min(500);
            let rows = tokio::task::spawn_blocking(move || bench::read_results(&lib, model.as_deref(), engine.as_deref(), limit)).await.unwrap_or_default();
            Ok((200, json!({"object": "list", "data": rows})))
        }
        _ => return None,
    };
    Some(r)
}

/// `{settings, model}` for one model, after `meta` was changed (or just read).
async fn settings_reply(me: &Arc<Inner>, id: &str, changed: Option<crate::modelmeta::ModelMeta>) -> Result<(u16, Value), ManageError> {
    let meta = match changed {
        Some(m) => m,
        None => {
            let (lib, id) = (me.library.clone(), id.to_string());
            tokio::task::spawn_blocking(move || ModelStore::new(&lib).get(&id)).await.map_err(|e| ManageError::new(500, Code::Internal, e.to_string()))??
        }
    };
    me.forget_catalog();
    let entry = me.models().await.iter().find(|m| m.id == id).cloned();
    Ok((200, json!({"settings": meta, "model": entry})))
}

async fn blocking_store<T: Send + 'static>(me: &Arc<Inner>, f: impl FnOnce(ModelStore) -> Result<T, ManageError> + Send + 'static) -> Result<T, ManageError> {
    let store = ModelStore::new(&me.library);
    tokio::task::spawn_blocking(move || f(store)).await.map_err(|e| ManageError::new(500, Code::Internal, e.to_string()))?
}

async fn set_settings(me: &Arc<Inner>, body: Option<Value>) -> Result<(u16, Value), ManageError> {
    let id = need_str(&body, "model")?;
    let b = body.unwrap_or(Value::Null);
    let policy: Option<AutoLoadPolicy> = match b.get("auto_load") {
        Some(v) => Some(serde_json::from_value(v.clone()).map_err(|_| bad("auto_load must be \"allow\" or \"deny\""))?),
        None => None,
    };
    let mmproj: Option<MmprojSetting> = match b.get("mmproj") {
        Some(v) => Some(serde_json::from_value(v.clone()).map_err(|_| bad("mmproj must be {\"mode\": \"auto\"}, {\"mode\": \"none\"} or {\"mode\": \"file\", \"file\": \"<id>\"}"))?),
        None => None,
    };
    // the chosen PLE table file (issue #62): a model id, or null to clear it back to the model's shard
    let ple_gguf: Option<Option<String>> = match b.get("ple_gguf") {
        Some(Value::Null) => Some(None),
        Some(Value::String(s)) => Some(Some(s.clone())),
        Some(_) => return Err(bad("ple_gguf must be a model id or null")),
        None => None,
    };
    // present and null means "no default profile"
    let default_profile: Option<Option<String>> = match b.get("default_profile") {
        Some(Value::Null) => Some(None),
        Some(Value::String(s)) => Some(Some(s.clone())),
        Some(_) => return Err(bad("default_profile must be a profile name or null")),
        None => None,
    };
    if policy.is_none() && mmproj.is_none() && ple_gguf.is_none() && default_profile.is_none() {
        return Err(bad("nothing to change: send auto_load, mmproj, ple_gguf or default_profile"));
    }
    let id2 = id.clone();
    let meta = blocking_store(me, move |s| {
        // Check everything before anything is saved: a refused change leaves the settings as they were.
        let mut last = s.get(&id2)?;
        if let Some(p) = policy {
            last = s.set_auto_load(&id2, p)?;
        }
        if let Some(m) = mmproj {
            last = s.set_mmproj(&id2, m)?;
        }
        if let Some(f) = &ple_gguf {
            last = s.set_ple_gguf(&id2, f.as_deref())?;
        }
        if let Some(d) = default_profile {
            last = s.set_default_profile(&id2, d.as_deref())?;
        }
        Ok(last)
    })
    .await?;
    settings_reply(me, &id, Some(meta)).await
}

async fn save_profile(me: &Arc<Inner>, body: Option<Value>) -> Result<(u16, Value), ManageError> {
    let id = need_str(&body, "model")?;
    let p = body.as_ref().and_then(|b| b.get("profile")).cloned().ok_or_else(|| bad("the request needs a \"profile\" object"))?;
    let profile: LaunchProfile = serde_json::from_value(p).map_err(|e| ManageError::new(422, Code::InvalidModelSettings, format!("the profile is not valid: {e}")))?;
    let id2 = id.clone();
    let meta = blocking_store(me, move |s| s.save_profile(&id2, profile)).await?;
    settings_reply(me, &id, Some(meta)).await
}

async fn delete_profile(me: &Arc<Inner>, body: Option<Value>) -> Result<(u16, Value), ManageError> {
    let id = need_str(&body, "model")?;
    let name = need_str(&body, "name")?;
    let id2 = id.clone();
    let meta = blocking_store(me, move |s| s.delete_profile(&id2, &name)).await?;
    settings_reply(me, &id, Some(meta)).await
}

/// The reply every launch-file route answers with: the path, whether a file is there, and the file with the
/// fingerprint an editor must send back to save (so a change outside Plinth is a conflict, never an overwrite).
fn params_value(model: &str, path: &str, loaded: Option<crate::launchfile::Loaded>) -> Value {
    match loaded {
        None => json!({ "model": model, "path": path, "exists": false, "file": Value::Null, "fingerprint": Value::Null }),
        Some(l) => json!({ "model": model, "path": l.path, "exists": true, "file": l.file, "fingerprint": l.fingerprint }),
    }
}

async fn params_reply(me: &Arc<Inner>, id: &str) -> Result<(u16, Value), ManageError> {
    let (lib, id2) = (me.library.clone(), id.to_string());
    let (path, loaded) = tokio::task::spawn_blocking(move || {
        // A model the library does not hold has no launch file: the same 404 its settings get.
        ModelStore::new(&lib).get(&id2)?;
        let files = crate::launchfile::LaunchFiles::default_root().map_err(|e| ManageError::new(500, Code::ParamsFileUnwritable, e))?;
        let path = files.path_for(&id2).map_err(|e| ManageError::new(422, Code::ParamsFileInvalid, e))?;
        let loaded = files.read(&id2).map_err(|e| e.into_manage().with("path", path.display().to_string()))?;
        Ok::<_, ManageError>((path.display().to_string(), loaded))
    })
    .await
    .map_err(|e| ManageError::new(500, Code::Internal, e.to_string()))??;
    Ok((200, params_value(id, &path, loaded)))
}

async fn change_params(me: &Arc<Inner>, body: Option<Value>, reset: bool) -> Result<(u16, Value), ManageError> {
    let id = need_str(&body, "model")?;
    let b = body.unwrap_or(Value::Null);
    let file: Option<crate::launchfile::LaunchFile> = if reset { None } else { Some(serde_json::from_value(b.get("file").cloned().ok_or_else(|| bad("the request needs a \"file\" object"))?)
        .map_err(|e| ManageError::new(422, Code::ParamsFileInvalid, format!("the launch file is not valid: {e}")))?) };
    let expected: Option<crate::launchfile::Fingerprint> = match b.get("expected") {
        None | Some(Value::Null) => None,
        Some(v) => Some(serde_json::from_value(v.clone()).map_err(|e| bad(format!("expected is not a fingerprint: {e}")))?),
    };
    let recover = b.get("recover").and_then(Value::as_bool) == Some(true);
    let me_lib = me.library.clone();
    let reply = tokio::task::spawn_blocking(move || {
        ModelStore::new(&me_lib).get(&id)?;
        let files = crate::launchfile::LaunchFiles::default_root().map_err(|e| ManageError::new(500, Code::ParamsFileUnwritable, e))?;
        let path = files.path_for(&id).map_err(|e| ManageError::new(422, Code::ParamsFileInvalid, e))?;
        let (saved, backup) = files.change(&id, file.as_ref(), expected.as_ref(), recover)
            .map_err(crate::launchfile::ParamError::into_manage)?;
        let mut reply = params_value(&id, &path.display().to_string(), saved);
        if let Some(path) = backup {
            reply["backup"] = json!(path.display().to_string());
        }
        Ok::<_, ManageError>(reply)
    })
    .await
    .map_err(|e| ManageError::new(500, Code::Internal, e.to_string()))??;
    Ok((200, reply))
}

/// Saves the options of a launch file as a named launch profile (the same store as the profiles screen), so a
/// configuration worth keeping can be started by name and picked as the model's default.
async fn params_as_profile(me: &Arc<Inner>, body: Option<Value>) -> Result<(u16, Value), ManageError> {
    let id = need_str(&body, "model")?;
    let name = need_str(&body, "name")?;
    let b = body.unwrap_or(Value::Null);
    let file: crate::launchfile::LaunchFile = match b.get("file") {
        Some(v) => serde_json::from_value(v.clone()).map_err(|e| ManageError::new(422, Code::ParamsFileInvalid, format!("the launch file is not valid: {e}")))?,
        None => {
            let (lib, id2) = (me.library.clone(), id.clone());
            tokio::task::spawn_blocking(move || {
                let files = crate::launchfile::LaunchFiles::default_root().map_err(|e| ManageError::new(500, Code::ParamsFileUnwritable, e))?;
                let _ = ModelStore::new(&lib).get(&id2)?;
                Ok::<_, ManageError>(files.read(&id2).map_err(crate::launchfile::ParamError::into_manage)?)
            })
            .await
            .map_err(|e| ManageError::new(500, Code::Internal, e.to_string()))??
            .ok_or_else(|| ManageError::new(404, Code::ParamsFileInvalid, format!("{id} has no launch file to save as a profile")))?
            .file
        }
    };
    let mut profile = file.to_profile();
    profile.name = name;
    let id2 = id.clone();
    let meta = blocking_store(me, move |s| s.save_profile(&id2, profile)).await?;
    settings_reply(me, &id, Some(meta)).await
}

fn set_autoload(me: &Arc<Inner>, body: Option<Value>) -> Result<(u16, Value), ManageError> {
    let b = body.ok_or_else(|| bad("send a JSON object"))?;
    let mut cfg = me.auto_cfg.read().unwrap().clone();
    if let Some(v) = b.get("timeout_secs") {
        cfg.timeout_secs = v.as_u64().ok_or_else(|| bad("timeout_secs must be a whole number of seconds"))?;
    }
    if let Some(v) = b.get("idle_unload_minutes") {
        cfg.idle_unload_minutes = v.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| bad("idle_unload_minutes must be a whole number of minutes (0 = off)"))?;
    }
    if let Some(v) = b.get("allow_remote") {
        cfg.allow_remote = v.as_bool().ok_or_else(|| bad("allow_remote must be true or false"))?;
    }
    if let Some(v) = b.get("switch_on_request") {
        cfg.switch_on_request = v.as_bool().ok_or_else(|| bad("switch_on_request must be true or false"))?;
    }
    cfg.validate().map_err(|m| ManageError::new(422, Code::InvalidAutoloadSettings, m))?;
    cfg.save(&me.library).map_err(|m| ManageError::new(500, Code::SettingsNotSaved, m))?;
    *me.auto_cfg.write().unwrap() = cfg.clone();
    Ok((200, json!(cfg)))
}

async fn fit(me: &Arc<Inner>, body: Option<Value>) -> Result<(u16, Value), ManageError> {
    let id = need_str(&body, "model")?;
    let b = body.unwrap_or(Value::Null);
    let profile = b.get("profile").and_then(Value::as_str).map(String::from);
    let embedding = b.get("embedding").and_then(Value::as_bool).unwrap_or(false);
    let mut launch = crate::modelmeta::resolve_launch(&me.library, &id, profile.as_deref(), embedding)?;
    let asked_engine = b.get("engine").and_then(Value::as_str);
    if let Some(e) = asked_engine {
        launch.engine = e.parse().map_err(|e: String| ManageError::new(400, Code::InvalidEngine, e))?;
    }
    if let Some(value) = b.get("build") {
        if let Some(build) = parse_build_field(launch.engine, value)? {
            launch.options.build = Some(build);
        }
    }
    if launch.options.build.is_none() {
        match crate::engine_build::default_build_choice(&me.library, launch.engine) {
            crate::engine_build::DefaultBuildChoice::Pinned(build) => launch.options.build = Some(build),
            crate::engine_build::DefaultBuildChoice::MissingActive => {
                return Err(ManageError::new(400, Code::NoBuild, format!("the active {} build named by active.json is not installed", launch.engine.label())).with("engine", launch.engine.as_str()));
            }
            crate::engine_build::DefaultBuildChoice::Unpinned => {}
        }
    }
    if let Some(p) = b.get("preset").and_then(Value::as_str) {
        launch.preset = p.parse::<PresetId>().map_err(|e| ManageError::new(400, Code::InvalidPreset, e))?;
    }
    if let Some(c) = b.get("context").and_then(Value::as_u64) {
        launch.options.context = u32::try_from(c).ok();
    }
    // The engine tuning the caller is about to start with (the Studio's parameters: cache type, Flash Attention, batch, threads,
    // the Strata reserves). A field left out keeps the profile's value; the estimate is then made for what will start, not for
    // f16 KV while the launch uses q8_0.
    if let Some(t) = b.get("tuning") {
        let asked: Tuning = serde_json::from_value(t.clone()).map_err(|e| ManageError::new(422, Code::InvalidModelSettings, format!("the tuning is not valid: {e}")))?;
        launch.options.tuning.merge_from(&asked);
    }
    // The person's own extra arguments the page is about to save: a hand-typed `-ctk q3_k` has to reach the estimate the
    // same way it reaches the launch, or the card describes f16 KV at the control's context while the start runs the
    // person's. The shape is checked here; the engine's own rules are checked by the plan (as a start does).
    if let Some(a) = b.get("extra_args") {
        let args: Vec<String> = match a {
            Value::Null => Vec::new(),
            Value::Array(list) => list
                .iter()
                .map(|v| v.as_str().map(String::from).ok_or_else(|| ManageError::new(422, Code::InvalidModelSettings, "the extra arguments must be a list of text (one element per argument)".to_string())))
                .collect::<Result<_, _>>()?,
            _ => return Err(ManageError::new(422, Code::InvalidModelSettings, "the extra arguments must be a list of text (one element per argument)".to_string())),
        };
        crate::types::validate_extra_args(&args).map_err(|e| ManageError::new(422, Code::InvalidModelSettings, e))?;
        launch.options.extra_args = args;
    }
    // "Will it load if a request asks for it now?" with no saved profile and no engine asked for means the engine a request would use:
    // the recommendation order's first entry that can start right now (a request never converts), llama.cpp when nothing is ready.
    let asked_engine = asked_engine.is_some();
    if launch.profile.is_none() && !asked_engine {
        let path = launch.model_path.clone();
        let model = tokio::task::spawn_blocking(move || ModelFiles::open(&path).ok()).await.ok().flatten();
        if let Some(model) = model {
            let hw = me.hardware().await;
            if let Some(engine) = crate::autoload::recommended_start_engine(me.factory.clone(), hw, model, launch.options.clone()).await {
                launch.engine = engine;
            }
        }
    }
    let adapter = match (me.factory)(launch.engine) {
        Ok(a) => a,
        Err(e) => return Ok((200, json!(crate::fit::FitReport::refuse(launch.engine, Code::EngineUnavailable, e.to_string())))),
    };
    // The saved draft model is looked up only for an engine that reads one (`SideInputs`): a fit for a native engine of a profile whose
    // draft was meant for llama.cpp is answered normally, while a fit for llama.cpp of a draft that is gone is the 404 it always was.
    let side = adapter.side_inputs();
    launch.options.draft_model = crate::modelmeta::resolve_draft(&me.library, launch.draft.as_deref(), side)?;
    let path = launch.model_path.clone();
    let (opts, preset) = (launch.options.clone(), launch.preset);
    let hw = me.hardware().await;
    let report = tokio::task::spawn_blocking(move || {
        match ModelFiles::open(&path) {
            Ok(m) => crate::fit::check(&*adapter, &m, &opts, preset, &hw),
            Err(e) => crate::fit::FitReport::refuse(adapter.id(), Code::EstimateUnavailable, e.to_string()),
        }
    })
    .await
    .map_err(|e| ManageError::new(500, Code::Internal, e.to_string()))?;
    Ok((200, json!({"report": report, "profile": launch.profile})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_values_are_decoded() {
        assert_eq!(query_value("?model=o%2Fr%2Fmain%2Fm.gguf&x=1", "model").as_deref(), Some("o/r/main/m.gguf"));
        assert_eq!(query_value("model=a+b", "model").as_deref(), Some("a b"));
        assert_eq!(query_value("model=100%", "model").as_deref(), Some("100%"));
        assert_eq!(query_value("a=1", "model"), None);
    }

    #[test]
    fn build_field_accepts_query_text_or_build_ref_and_checks_the_engine() {
        let engine = crate::types::EngineId::Ninfer;
        assert_eq!(parse_build_field(engine, &json!("120a:cuda13")).unwrap().unwrap().version, "120a");
        assert_eq!(parse_build_field(engine, &json!("86-cuda13")).unwrap().unwrap().version, "86");
        let object = json!({"engine": "ninfer", "version": "86", "backend": "cuda13"});
        assert_eq!(parse_build_field(engine, &object).unwrap().unwrap().version, "86");
        assert!(parse_build_field(engine, &Value::Null).unwrap().is_none());
        assert!(parse_build_field(engine, &json!({"engine": "llama_cpp", "version": "b1", "backend": "cpu"})).is_err());
        assert!(parse_build_field(engine, &json!({"engine": "ninfer", "version": "", "backend": "cuda13"})).is_err());
        assert!(parse_build_field(engine, &json!("120a")).is_err());
    }

    #[test]
    fn explicit_catalog_build_is_parsed_and_a_missing_selection_stays_none() {
        let dir = tempfile::tempdir().unwrap();
        let lib = crate::library::Library::new(dir.path().join("library"));
        let engine = crate::types::EngineId::Ninfer;
        assert_eq!(selected_build_from_query(&lib, engine, None, None, None), None);
        let want = BuildRef { engine, version: "120a".into(), backend: crate::types::Backend::Cuda13 };
        for (b, v, k) in [
            (Some("120a-cuda13".to_string()), None, None),
            (Some("120a/cuda13".to_string()), None, None),
            (None, Some("120a".to_string()), Some("cuda13".to_string())),
        ] {
            assert_eq!(selected_build_from_query(&lib, engine, b, v, k), Some(Some(want.clone())));
        }
        for unresolved in ["999-missing", "not-a-build", "120a:cuda99"] {
            assert_eq!(
                selected_build_from_query(&lib, engine, Some(unresolved.into()), None, None),
                Some(None),
                "an explicit unresolved build must stay distinct from the default: {unresolved}",
            );
        }
        assert_eq!(
            selected_build_from_query(&lib, engine, None, Some("120a".into()), None),
            Some(None),
            "a partial version/backend selection is unresolved, not the active default",
        );
    }
}
