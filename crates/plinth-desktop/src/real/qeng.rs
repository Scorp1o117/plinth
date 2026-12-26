//! Strata (native pack and GGUF-derived), PolyStrata and Basalt through plinth-engines.
//! All three were verified with one model only (Qwen4-35B-A3B from SC117); a model outside that set is
//! planned with a warning and the engine decides, and this module refuses only what cannot be built
//! (a missing file the engine reads).
//!
//! Install and prepare are blocking calls in plinth-engines. They run in `spawn_blocking`, report through `Progress`
//! (events out, `cancelled()` in) and are watched by the size guard.

use super::{
    errors::{self, m, mp, ui, UiErr},
    guard::{self, Big},
    hw::engine_facts,
    prepare::{ev, ev_err},
    state::{gb, App, PlanRec, TaskCtl},
};
use plinth_engines::{
    adapter::{EngineAdapter, Progress, ProgressEvent},
    basalt::{self, BasaltAdapter},
    download::{Downloader, RuntimeDownloader},
    install,
    ninfer::NinferAdapter,
    kvmem::KvmemAdapter,
    polystrata::PolyStrataAdapter,
    strata::StrataAdapter,
    EngineId, FoundBuild, HardwareFacts, InstalledBuild, LaunchOptions, Library as EngLibrary, ModelFiles, PrepPlan, RejectedBuild, SupportLevel,
};
use plinth_core::msg::{Code, Coded};
use plinth_runtime::DownloaderConfig;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc},
    time::Duration,
};
use tauri::AppHandle;

mod roles;

pub const Q4: [EngineId; 5] = [EngineId::Strata, EngineId::Polystrata, EngineId::Basalt, EngineId::Ninfer, EngineId::Kvmem];

pub fn is_q4(engine: &str) -> bool {
    matches!(engine, "strata" | "polystrata" | "basalt" | "ninfer" | "kvmem")
}

/// Whether a launch of `engine` on the file at `path` is the Strata native-pack route (the only route whose engine
/// program differs); every other combination is the GGUF route. Used to judge a person's extra arguments for the
/// engine that will actually start (see `plinth_engines::types::extra_args`).
pub fn is_strata_native_engine(engine: EngineId, path: &Path) -> bool {
    engine == EngineId::Strata && plinth_engines::qwen4::is_strata_native(path)
}

pub fn engine_id(s: &str) -> Option<EngineId> {
    s.parse().ok()
}

pub fn label(id: EngineId) -> &'static str {
    match id {
        EngineId::LlamaCpp => "llama.cpp",
        EngineId::Strata => "Strata",
        EngineId::Polystrata => "PolyStrata",
        EngineId::Basalt => "Basalt",
        EngineId::Ninfer => "NInfer",
        EngineId::Kvmem => "KVMem",
    }
}

/// The Basalt gate is gone: nothing here reads a switch or `PLINTH_EXPERIMENTAL`.

fn downloader(app: &App, root: &Path) -> Option<Arc<dyn Downloader>> {
    RuntimeDownloader::with_config(root, DownloaderConfig::from_settings(&app.settings())).ok().map(|d| Arc::new(d) as Arc<dyn Downloader>)
}

/// An adapter for one of the three. Build it inside `spawn_blocking` (the downloader owns a blocking runtime).
pub fn make(app: &App, root: &Path, id: EngineId) -> Result<Arc<dyn EngineAdapter>, UiErr> {
    make_with_scan(app, root, id, false)
}

pub(super) fn make_with_scan(app: &App, root: &Path, id: EngineId, include_saved: bool) -> Result<Arc<dyn EngineAdapter>, UiErr> {
    let lib = EngLibrary::new(root);
    let dl = downloader(app, root);
    let scans = super::engine::scan_dirs(app, include_saved);
    let origin = "a folder you chose";
    let mirrors = plinth_engines::mirrors::EngineMirrors::of_settings(&app.settings());
    Ok(match id {
        EngineId::Strata => {
            let mut a = StrataAdapter::new(lib);
            if let Some(d) = dl {
                a = a.with_downloader(d);
            }
            a = a.with_mirrors(mirrors);
            for s in scans {
                a = a.with_scan_dir(s, origin);
            }
            Arc::new(a)
        }
        EngineId::Polystrata => {
            let mut a = PolyStrataAdapter::new(lib);
            if let Some(d) = dl {
                a = a.with_downloader(d);
            }
            a = a.with_mirrors(mirrors);
            for s in scans {
                a = a.with_scan_dir(s, origin);
            }
            Arc::new(a)
        }
        EngineId::Basalt => {
            let mut a = BasaltAdapter::new(lib);
            if let Some(d) = dl {
                a = a.with_downloader(d);
            }
            a = a.with_mirrors(mirrors);
            for s in scans {
                a = a.with_scan_dir(s, origin);
            }
            Arc::new(a)
        }
        EngineId::Ninfer => {
            let mut a = NinferAdapter::new(lib);
            for s in scans {
                a = a.with_scan_dir(s, origin);
            }
            Arc::new(a)
        }
        EngineId::Kvmem => {
            let mut a = KvmemAdapter::new(lib);
            for s in scans {
                a = a.with_scan_dir(s, origin);
            }
            Arc::new(a)
        }
        EngineId::LlamaCpp => return Err(ui(Code::InternalError, &[("detail", json!("llama.cpp does not use this path"))], &[])),
    })
}

fn level(l: SupportLevel) -> &'static str {
    match l {
        SupportLevel::Recommended => "recommended",
        SupportLevel::Works => "works",
        SupportLevel::Limited => "limited",
        SupportLevel::Unsupported => "unsupported",
    }
}

/// One engine row for `engine_list`. Reads the library and the hardware facts only; nothing is scanned or downloaded.
pub fn info(app: &App, root: &Path, facts: &HardwareFacts, id: EngineId) -> Value {    let (role, name) = ("specialist", label(id));
    let Ok(a) = make_with_scan(app, root, id, true) else { return json!({ "id": id.as_str(), "name": name, "role": role, "installed": false, "note": Value::Null, "size_mb": 0 }) };
    let sup = a.probe_support(facts);
    let lib = EngLibrary::new(root);
    let pointer_read = plinth_engines::active::read_state(&lib, id);
    let built: Vec<InstalledBuild> = a.installed();
    let folders: Vec<String> = built.iter().map(plinth_engines::active::dir_name).collect();
    let folder_refs: Vec<&str> = folders.iter().map(String::as_str).collect();
    let reading = match &pointer_read {
        plinth_engines::active::PointerRead::Absent => roles::Reading::Absent,
        plinth_engines::active::PointerRead::Broken => roles::Reading::Broken,
        plinth_engines::active::PointerRead::Present(pointer) => roles::Reading::Present {
            active: pointer.active.as_str(),
            previous: pointer.previous.as_deref(),
        },
    };
    let assessment = roles::assess(&folder_refs, reading);
    let active_state = assessment.active_state;
    let previous_state = assessment.previous_state;
    let role_rows = assessment.roles;
    let wanted = a.recommend_build(facts);
    let mut installed = Vec::new();
    let mut builds_json = Vec::new();
    for (b, role) in built.into_iter().zip(role_rows) {
        if wanted.is_none() || install::usable_build(id, facts, b.build.backend) {
            builds_json.push(engine_list_build_entry_json(&b, role));
            installed.push(b);
        }
    }
    // The builds, and the folders that hold an engine-shaped executable but are not (yet) usable, in one scan: a folder someone
    // pointed Plinth at is listed with what to fix instead of being silently left out (issue #124).
    let (builds, rejected) = a.discover_with_rejected();
    let mut found: Vec<Value> = builds.into_iter().filter(|f| !f.root.starts_with(root)).map(|f| {
        let linked = installed.iter().any(|b| super::engine::same_found_executable(b, &f));
        super::engine::found_json(&f, linked)
    }).collect();
    found.extend(rejected.into_iter().filter(|r| !r.root.starts_with(root) && !already_imported_from(&installed, r)).map(|r| super::engine::rejected_json(&r)));
    // A shared control bundle alone is not a downloadable engine (#307).
    let plan = if matches!(id, EngineId::Ninfer | EngineId::Kvmem) {
        install_plan_for(&lib, id, facts).ok()
    } else {
        a.recommend_build(facts).and_then(|_| install::plan_install_for(&lib, id, facts).ok())
    };
    let missing: u64 = plan.as_ref().map(|p| p.download_bytes()).unwrap_or(0);
    // PolyStrata's MTP draft vocabulary is the one in its installed control folder (`terminal/data/draft_vocab.bin`); the
    // Parameters screen shows the exact flag the start will pass, and nothing when the file is not there (issue #135).
    let draft_vocab = (id == EngineId::Polystrata)
        .then(|| installed.first().and_then(|b| b.components.get("control_dir")).and_then(|d| plinth_engines::control::draft_vocab_file(d)))
        .flatten()
        .map(|p| p.display().to_string());
    let note = match id {
        EngineId::Strata => m(Code::EngineNoteStrata),
        EngineId::Polystrata => m(Code::EngineNotePolystrata),
        EngineId::Ninfer => m(Code::EngineNoteNinfer),
        EngineId::Kvmem => m(Code::EngineNoteKvmem),
        _ => m(Code::EngineNoteBasalt),
    };
    json!({
        "id": id.as_str(), "name": name, "role": role, "note": note,
        "build": installed.first().map(|b| format!("{} {} · {}", name, b.build.version, b.build.backend.label())).unwrap_or_default(),
        "builds": builds_json,
        "active_state": active_state, "previous_state": previous_state,
        "size_mb": missing / 1_000_000, "needs_convert": !matches!(id, EngineId::Polystrata | EngineId::Kvmem), "installed": !installed.is_empty(),
        "draft_vocab": draft_vocab,
        "ram": ram_json(id, ram_now(id)),
        // The plain sentence of the RAM figure when it is below the verified one: a label beside the engine, never a refusal.
        "ram_note": ram_label(id, ram_now(id)).map_or(Value::Null, |c| c.to_json()),
        "launch_missing_runtime": super::launch_check::missing_runtime(id, &installed),
        "support": { "level": level(sup.level), "reasons": sup.reasons },
        "install_parts": plan.as_ref().map(|p| p.items.iter().map(|i| json!({ "name": i.name, "label": i.label, "bytes": i.assets.iter().map(|a| a.size).sum::<u64>(), "present": i.present })).collect::<Vec<_>>()).unwrap_or_default(),
        "install_note": plan.as_ref().and_then(|p| p.note.clone()),
        "native_pack": basalt::notice::NATIVE_PACK.json(),
        "found": found,
    })
}

/// Which engines can run this model on this PC, best first ([`plinth_engines::recommend`]): llama.cpp last, and only the engines whose
/// kernels were built for this model's architecture with it. Header and file sizes decide (the adapters' own check), not the name; a
/// file set outside an engine's verified set stays listed with its warning.
#[cfg(test)]
fn engines_for(app: &App, root: &Path, model: &ModelFiles, facts: &HardwareFacts) -> Vec<(EngineId, plinth_engines::Support)> {
    let of = |id: EngineId| make(app, root, id).ok();
    plinth_engines::recommend::engine_order_with(facts, model, &of).into_iter().map(|c| (c.engine, c.support)).collect()
}

pub fn model_files(path: &Path) -> Result<ModelFiles, UiErr> {
    ModelFiles::open(path).map_err(|e| errors::from_engines(&e))
}

/// Opens the model for a launch/prepare of `engine`: for Strata's GGUF route the explicit PLE choice may fill a proven
/// missing last split piece (see [`plinth_engines::qwen4::open_gguf_with_ple`]); every other engine and native pack
/// keeps the strict opener and its missing-shard refusal.
pub(crate) fn model_files_for_launch(path: &Path, engine: EngineId, ple: Option<&Path>) -> Result<ModelFiles, UiErr> {
    if engine == EngineId::Strata && !is_native_strata_selection(path) && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("gguf")) {
        plinth_engines::qwen4::open_gguf_with_ple(path, ple).map_err(|e| errors::from_engines(&e))
    } else {
        model_files(path)
    }
}

/// What the conversion of this model is expected to write, when no build is installed yet and the adapter cannot plan: the
/// verified file set (content proven by its SHA-256) has its measured sizes, any other file or files that only have its sizes the upper bound of its own tensors (never the reference model's
/// size). The plan made after the install is the one the approval is held to.
fn estimated_write(lib: &EngLibrary, id: EngineId, model: &ModelFiles) -> u64 {
    plinth_engines::write_estimate::preview(lib, id, model).map_or(15 << 20, |e| e.bytes)
}

/// The most the run may have written in its conversion folder: what the user approved in the plan (the conversion's size, an
/// estimate unless the files are the verified set), plus what an earlier, interrupted run already left there (it counts too),
/// plus the allowance for the folder's own small files. The executor stops a run past it.
pub fn approved_write_cap(plan: &Value) -> u64 {
    let approved = plan["confirm"]["write_bytes"].as_u64().unwrap_or(0);
    let held = plan["q4"]["derived"]["written_bytes"].as_u64().unwrap_or(0);
    approved.saturating_add(held).saturating_add(plinth_engines::convert::CAP_SLACK)
}

/// The identity of the model files the user was shown when they approved (`q4.inputs` of the plan), if the plan had one.
pub fn approved_inputs(plan: &Value) -> Option<plinth_engines::types::InputIdentity> {
    serde_json::from_value(plan["q4"]["inputs"].clone()).ok()
}

/// The identity of the model files as they are now, from what Plinth holds (no model file is read that has a digest on record, and
/// no engine is needed): a GGUF model by the digests recorded for its parts, a native pack by the digests recorded for its pack and
/// its PLE table plus its four tokenizer files. A part whose record no longer fits the file (it was replaced, restored or edited)
/// makes the whole a preview, which is never the approved content.
fn identity_now(lib: &EngLibrary, model: &ModelFiles) -> Result<plinth_engines::types::InputIdentity, UiErr> {
    plinth_engines::qwen4::identity_now(lib, model).map_err(|e| errors::from_engines(&e))
}

fn identity_now_with_ple(lib: &EngLibrary, model: &ModelFiles, ple: Option<&Path>) -> Result<plinth_engines::types::InputIdentity, UiErr> {
    plinth_engines::qwen4::identity_now_with_ple(lib, model, ple).map_err(|e| errors::from_engines(&e))
}

/// Whether this Basalt model is a GGUF conversion (whose approval includes the resolved vision
/// choice) rather than a native `.basalt` pack (which reads no separate projector).
fn basalt_conversion(model: &ModelFiles) -> bool {
    !plinth_engines::basalt::native_pack::is_basalt_pack(model)
}

/// Use the same row for planning, conversion, readiness and launch. An unreadable
/// explicit choice must not turn into automatic projector discovery.
fn basalt_vision_choice(
    lib: &EngLibrary, engine: EngineId, model: &ModelFiles, model_id: Option<&str>,
) -> Result<Option<plinth_engines::MmprojChoice>, UiErr> {
    if engine != EngineId::Basalt || !basalt_conversion(model) {
        return Ok(None);
    }
    // Commit-pinned plans can arrive without the row id. Resolve the same path
    // as launch, while always giving an explicitly selected row priority.
    let inferred = model_id.is_none().then(|| library_model_id(lib, lib.root(), model.first())).flatten();
    match model_id.or(inferred.as_deref()) {
        Some(id) => plinth_engines::modelmeta::vision_choice(lib, id).map_err(|e| UiErr::of(e.coded())),
        None => Ok(None),
    }
}

/// The approval identity for one engine: Strata's PLE table is handled by its callers; a Basalt
/// GGUF conversion binds the actual resolved vision choice; every other engine keeps the ordinary
/// model-file identity.
fn identity_now_for_engine(lib: &EngLibrary, model: &ModelFiles, engine: EngineId, choice: Option<&plinth_engines::MmprojChoice>) -> Result<plinth_engines::types::InputIdentity, UiErr> {
    if engine == EngineId::Basalt && basalt_conversion(model) {
        Ok(plinth_engines::qwen4::basalt_input_identity(lib, model, choice))
    } else {
        identity_now(lib, model)
    }
}

/// Like [`identity_now_for_engine`] for a start/prepare check: reads the selected projector's bytes
/// in full so a same-size/same-time replacement cannot keep an old approved digest.
fn identity_now_verified_for_engine(lib: &EngLibrary, model: &ModelFiles, engine: EngineId, choice: Option<&plinth_engines::MmprojChoice>) -> Result<plinth_engines::types::InputIdentity, UiErr> {
    if engine == EngineId::Basalt && basalt_conversion(model) {
        Ok(plinth_engines::qwen4::basalt_input_identity_now(lib, model, choice))
    } else {
        identity_now(lib, model)
    }
}

fn ple_ui_err(id: &str, e: plinth_engines::manage::ManageError) -> UiErr {
    let mut coded = e.coded();
    if coded.code == Code::StrataNoPleSource {
        coded.params.entry("model").or_insert_with(|| json!(id));
        coded.params.entry("tensor").or_insert_with(|| json!(plinth_engines::qwen4::PLE_TENSOR));
        coded.params.entry("file").or_insert_with(|| json!(e.message.clone()));
        coded.params.entry("renamed").or_insert_with(|| json!(""));
    }
    UiErr::of(coded)
}

/// Resolve and validate the chosen PLE table in the context of the resolved model path, not only the
/// library row's stored first path: a mixed split's verified source alias is where the adjacent present
/// shards actually live, so the PLE-aware opener can prove the missing last piece against them.
fn resolve_ple_for_model_path(
    lib: &EngLibrary,
    model_path: &Path,
    model_id: &str,
    meta: &plinth_engines::modelmeta::ModelMeta,
    launch_ple: Option<&str>,
    side: plinth_engines::adapter::SideInputs,
) -> Result<Option<PathBuf>, UiErr> {
    if !side.ple { return Ok(None); }
    if is_native_strata_selection(model_path) || !model_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("gguf")) {
        return plinth_engines::modelmeta::resolve_ple(lib, model_id, meta, launch_ple, side).map_err(|e| ple_ui_err(model_id, e));
    }
    let Some(file_id) = meta.ple_gguf.as_deref().or(launch_ple) else { return Ok(None); };
    let path = match plinth_engines::modelmeta::resolve_model_file(lib, file_id) {
        Ok(path) => path,
        Err(message) => {
            let mut e = plinth_engines::manage::ManageError::new(404, Code::StrataNoPleSource, message);
            e.params.insert("model".into(), model_id.into());
            e.params.insert("tensor".into(), plinth_engines::qwen4::PLE_TENSOR.into());
            e.params.insert("file".into(), file_id.into());
            e.params.insert("renamed".into(), "".into());
            return Err(ple_ui_err(model_id, e));
        }
    };
    let model = model_files_for_launch(model_path, EngineId::Strata, Some(&path))?;
    plinth_engines::qwen4::gguf_ple_source_with(&model, Some(&path)).map_err(|e| errors::from_engines(&e))?;
    Ok(Some(path))
}

/// A selection that opens the Strata native-pack route (including a selected `.strata` companion, which
/// `ModelFiles::open` resolves to the package's main pack). That route reads only its package's PLE companion.
fn is_native_strata_selection(model_path: &Path) -> bool {
    plinth_engines::qwen4::is_strata_native(model_path)
}

/// The model id of `model_path` in the library, including a file an import referenced in place.
pub(crate) fn library_model_id(lib: &EngLibrary, root: &Path, model_path: &Path) -> Option<String> {
    super::hub::split_model_path(root, model_path)
        .map(|(_, _, id)| id)
        .or_else(|| plinth_engines::manage::model_id_of_file(lib, model_path))
}

/// The PLE choice a launch of `model_path` for `model_id` resolves to for an already resolved profile or launch
/// file reference: the model's own saved setting wins inside `resolve_ple`, then the reference; a native pack
/// ignores GGUF PLE references because its own companion is the table it reads.
pub(crate) fn ple_for_launch(
    lib: &EngLibrary,
    model_path: &Path,
    model_id: &str,
    profile_ple: Option<&str>,
    side: plinth_engines::adapter::SideInputs,
) -> Result<Option<PathBuf>, UiErr> {
    if !side.ple || is_native_strata_selection(model_path) {
        return Ok(None);
    }
    let Ok(meta) = plinth_engines::modelmeta::ModelStore::new(lib).get(model_id) else { return Ok(None) };
    resolve_ple_for_model_path(lib, model_path, model_id, &meta, profile_ple, side)
}

/// The PLE table a launch of `model_path` uses for `engine`. An explicit named profile (`Some(name)`) supplies its
/// own PLE reference and never reads the ordinary per-model launch file or default profile, matching
/// `resolve_launch(..., Some(name), ...)`. Without a named profile, the saved model setting, per-model launch file
/// and default profile follow the same precedence as `start_resolved`, and the effective launch file / default
/// profile is read only for the engine the caller is preparing or starting. `params_root` is the launch-file folder
/// (`None` is Plinth's data folder; tests pass a throw-away folder).
fn effective_ple_for_profile_with_params(
    lib: &EngLibrary,
    root: &Path,
    model_path: &Path,
    engine: EngineId,
    side: plinth_engines::adapter::SideInputs,
    profile: Option<&str>,
    params_root: Option<&Path>,
) -> Result<Option<PathBuf>, UiErr> {
    effective_ple_for_profile_with_id(lib, root, model_path, None, engine, side, profile, params_root)
}

/// [`effective_ple_for_profile_with_params`] with the logical library row id already resolved by the caller.
/// A verified source alias of a mixed split is outside every sidecar row, so path inference would lose the
/// selected row's saved PLE table; the explicit id keeps prepare, approval and start on the same table.
fn effective_ple_for_profile_with_id(
    lib: &EngLibrary,
    root: &Path,
    model_path: &Path,
    model_id: Option<&str>,
    engine: EngineId,
    side: plinth_engines::adapter::SideInputs,
    profile: Option<&str>,
    params_root: Option<&Path>,
) -> Result<Option<PathBuf>, UiErr> {
    if engine != EngineId::Strata || !side.ple || is_native_strata_selection(model_path) {
        return Ok(None);
    }
    let Some(id) = model_id.map(str::trim).filter(|id| !id.is_empty()).map(str::to_owned)
        .or_else(|| library_model_id(lib, root, model_path)) else { return Ok(None) };
    let Ok(meta) = plinth_engines::modelmeta::ModelStore::new(lib).get(&id) else { return Ok(None) };
    let launch_ple = match profile {
        Some(name) => meta.profile(name).filter(|p| p.engine == engine).and_then(|p| p.ple_gguf.clone()),
        None => {
            let launch = plinth_engines::modelmeta::resolve_launch_with_params(lib, &id, None, false, params_root)
                .map_err(|e| ui(Code::ParamsFileInvalid, &[("detail", json!(e.message.clone()))], &[errors::GO_PARAMS]))?;
            if launch.profile.as_deref() == Some(plinth_engines::modelmeta::PARAMS_FILE_PROFILE)
                || (launch.profile.is_some() && launch.engine == engine)
            {
                launch.ple
            } else {
                None
            }
        }
    };
    resolve_ple_for_model_path(lib, model_path, &id, &meta, launch_ple.as_deref(), side)
}

fn effective_ple_with_params(
    lib: &EngLibrary,
    root: &Path,
    model_path: &Path,
    engine: EngineId,
    side: plinth_engines::adapter::SideInputs,
    params_root: Option<&Path>,
) -> Result<Option<PathBuf>, UiErr> {
    effective_ple_for_profile_with_params(lib, root, model_path, engine, side, None, params_root)
}

/// [`effective_ple_with_params`] with Plinth's data folder for launch files.
fn effective_ple(lib: &EngLibrary, root: &Path, model_path: &Path, engine: EngineId, side: plinth_engines::adapter::SideInputs) -> Result<Option<PathBuf>, UiErr> {
    effective_ple_with_params(lib, root, model_path, engine, side, None)
}

/// Resolves the PLE choice a plain launch of a model below (or referenced by) the library uses, for Strata only,
/// and returns its refusal when the chosen file is gone or invalid instead of silently planning with another source.
fn saved_ple_with_model(lib: &EngLibrary, root: &Path, model_path: &Path, engine: EngineId, model_id: Option<&str>) -> Result<Option<PathBuf>, UiErr> {
    effective_ple_for_profile_with_id(lib, root, model_path, model_id, engine, plinth_engines::adapter::SideInputs::for_engine(engine), None, None)
}

fn saved_ple(lib: &EngLibrary, root: &Path, model_path: &Path, engine: EngineId) -> Result<Option<PathBuf>, UiErr> {
    saved_ple_with_model(lib, root, model_path, engine, None)
}

/// A plan can be approved only with an identity of content for its model files: `Err` is the coded refusal (`plan_inputs_unresolved`).
pub fn check_approvable(plan: &Value, model: &str) -> Result<plinth_engines::types::InputIdentity, UiErr> {
    approved_inputs(plan).filter(|i| i.approvable()).ok_or_else(|| ui(Code::PlanInputsUnresolved, &[("model", json!(model))], &[errors::REPREPARE_RETRY]))
}

/// The files of the model at `model_path` against the identity the user approved: `plan_input_changed` when they are not those
/// files, `plan_inputs_unresolved` when there is no approval of content to hold them to. Blocking, reads no model file.
pub fn hold_to_approved(root: &Path, model_path: &Path, approved: Option<&plinth_engines::types::InputIdentity>) -> Result<(), UiErr> {
    hold_to_approved_for_engine(root, model_path, EngineId::Strata, approved)
}

/// [`hold_to_approved`] for one engine: a Strata GGUF model's saved PLE choice is part of the identity that is rechecked,
/// so a PLE table replaced after approval makes the reuse/start path refuse with `plan_input_changed`.
pub fn hold_to_approved_for_engine(root: &Path, model_path: &Path, engine: EngineId, approved: Option<&plinth_engines::types::InputIdentity>) -> Result<(), UiErr> {
    hold_to_approved_for_model(root, model_path, engine, None, approved)
}

/// [`hold_to_approved_for_engine`] for a start that already carries the logical library row id (a verified
/// mixed-split source alias is not named by a sidecar row, so only the id can recover the selected PLE table).
pub fn hold_to_approved_for_model(root: &Path, model_path: &Path, engine: EngineId, model_id: Option<&str>, approved: Option<&plinth_engines::types::InputIdentity>) -> Result<(), UiErr> {
    let lib = EngLibrary::new(root);
    let ple = if engine == EngineId::Strata { saved_ple_with_model(&lib, root, model_path, engine, model_id)? } else { None };
    let model = model_files_for_launch(model_path, engine, ple.as_deref())?;
    let choice = basalt_vision_choice(&lib, engine, &model, model_id)?;
    let now = if engine == EngineId::Strata {
        identity_now_with_ple(&lib, &model, ple.as_deref())?
    } else {
        identity_now_verified_for_engine(&lib, &model, engine, choice.as_ref())?
    };
    plinth_engines::qwen4::hold_to_approved(approved, Some(&now), &model).map_err(|e| errors::from_engines(&e))
}

/// [`hold_to_approved`] with the launch options already resolved (the start's actual PLE choice, not only the saved model
/// setting): the identity is the one the plan named, so a PLE changed between plan/prepare and the start is refused.
pub fn hold_to_approved_with_ple(root: &Path, model_path: &Path, ple: Option<&Path>, approved: Option<&plinth_engines::types::InputIdentity>) -> Result<(), UiErr> {
    let model = model_files_for_launch(model_path, EngineId::Strata, ple)?;
    let now = identity_now_with_ple(&EngLibrary::new(root), &model, ple)?;
    plinth_engines::qwen4::hold_to_approved(approved, Some(&now), &model).map_err(|e| errors::from_engines(&e))
}

/// Holds a start's approved files to what the started engine actually reads: Strata's GGUF route uses its
/// resolved PLE choice in the approval identity; every other engine keeps the ordinary model identity.
pub fn hold_to_approved_for_start(root: &Path, model_path: &Path, engine: EngineId, ple: Option<&Path>, approved: Option<&plinth_engines::types::InputIdentity>) -> Result<(), UiErr> {
    hold_to_approved_for_start_with_model(root, model_path, engine, ple, None, approved)
}

/// [`hold_to_approved_for_start`] with the exact library row id so a Basalt conversion's saved
/// vision choice is resolved for this start, not guessed from an unrelated model id.
pub fn hold_to_approved_for_start_with_model(root: &Path, model_path: &Path, engine: EngineId, ple: Option<&Path>, model_id: Option<&str>, approved: Option<&plinth_engines::types::InputIdentity>) -> Result<(), UiErr> {
    if engine == EngineId::Strata {
        hold_to_approved_with_ple(root, model_path, ple, approved)
    } else {
        hold_to_approved_for_model(root, model_path, engine, model_id, approved)
    }
}

/// Before a plan is shown for approval: reads the model files that Plinth has no digest for (once, with progress), so that the
/// identity in the plan is of content and not a preview. A GGUF model's parts and a native pack's `.strata` pack and PLE table are
/// large and are read here exactly once (the record remembers them while size and time stay the same); the tokenizer files are read
/// by every plan. The caller loads the model first, so that its sink can name each part of the set (the prepare screen shows
/// "part n of m").
pub fn resolve_model_for_approval(root: &Path, model: &ModelFiles, sink: &dyn plinth_engines::adapter::Progress) -> Result<(), UiErr> {
    resolve_model_for_approval_with_ple(root, model, None, sink)
}

/// [`resolve_model_for_approval`] including the chosen PLE table a Strata GGUF launch will read, so the approval identity
/// is of content before the plan is shown. Runs in the caller's blocking worker with progress and cancellation.
pub fn resolve_model_for_approval_with_ple(root: &Path, model: &ModelFiles, ple: Option<&Path>, sink: &dyn plinth_engines::adapter::Progress) -> Result<(), UiErr> {
    let lib = EngLibrary::new(root);
    if ple.is_some() {
        plinth_engines::qwen4::resolve_content_with_ple(&lib, model, ple, sink).map_err(|e| errors::from_engines(&e))
    } else {
        plinth_engines::qwen4::resolve_content(&lib, model, sink).map_err(|e| errors::from_engines(&e))
    }
}

fn installed_for(a: &dyn EngineAdapter, facts: &HardwareFacts) -> Vec<InstalledBuild> {
    let wanted = a.recommend_build(facts);
    // A build that runs here is listed even when the catalog would install another one: the CUDA 12.4 build on an RTX 50 runs
    // through the driver's JIT, so it is not hidden from the person who has it (the plan says so).
    a.installed().into_iter().filter(|b| wanted.is_none() || install::usable_build(a.id(), facts, b.build.backend)).collect()
}

fn engine_list_build_entry_json(b: &InstalledBuild, role: roles::Roles) -> Value {
    json!({
        "engine": b.build.engine.as_str(), "version": b.build.version, "backend": b.build.backend.as_str(),
        "value": b.build.dir_name(), "active": role.active, "previous": role.previous,
    })
}

fn selected_build_entry_json(b: &InstalledBuild) -> Value {
    json!({
        "engine": b.build.engine.as_str(), "version": b.build.version, "backend": b.build.backend.as_str(),
        "value": b.build.dir_name(), "root": b.root.to_string_lossy(), "server_exe": b.server_exe.to_string_lossy(),
    })
}

/// A prepare run reads the selected build from the top-level plan; Q4 plans also wrap the
/// engine plan under `q4` (older/history plans may only carry it there).
fn plan_selected_build(plan: &Value) -> Option<plinth_engines::BuildRef> {
    let value = if plan["selected_build"].is_null() { &plan["q4"]["selected_build"] } else { &plan["selected_build"] };
    if value.is_null() {
        None
    } else {
        serde_json::from_value::<plinth_engines::BuildRef>(value.clone()).ok()
    }
}

/// One selection rule for plan, conversion, start and engine_list: explicit choices and active.json
/// are followed exactly; a missing explicit build or a broken active pointer never falls back to
/// another installed build. A library with no active pointer keeps the first-installed default,
/// except that Strata's model-aware paths leave it unpinned so the adapter can reuse the build whose
/// converted files are ready. The selected build and pointer state come from one active.json read.
struct ModelBuildSelection {
    chosen: Option<InstalledBuild>,
    strata_unpinned: bool,
}

fn selected_installed_state(lib: &EngLibrary, id: EngineId, selected: Option<&plinth_engines::BuildRef>) -> Result<ModelBuildSelection, UiErr> {
    let selection = plinth_engines::engine_build::selected_build_state(lib, id, selected);
    if selection.build.is_none() && (selected.is_some() || !selection.active_absent) {
        return Err(ui(Code::NoBuild, &[("engine", json!(label(id)))], &[]));
    }
    let strata_unpinned = id == EngineId::Strata && selected.is_none() && selection.active_absent;
    Ok(ModelBuildSelection { chosen: selection.build, strata_unpinned })
}

/// Whether this folder is the source of a build that is installed right now and has not changed since the import. Such a
/// folder is not "found, not yet usable" any more: it was checked and imported, and the explicit check of issue #281 must
/// not be offered for it a second time.
///
/// The evidence is the build's own record and its files (see
/// [`plinth_engines::engine_build::source_still_is`]): the record names this very folder - a folder of the same name or
/// version elsewhere is not it - and the files are still the ones the build was made from. Without that evidence (no
/// build, a build that was uninstalled, a folder that changed or went missing, a record that cannot be read) the folder
/// stays listed with its reason and its entry.
fn already_imported_from(installed: &[InstalledBuild], r: &RejectedBuild) -> bool {
    let Some(exe) = r.exe.as_deref() else { return false };
    installed.iter().any(|b| b.build.engine == r.engine && plinth_engines::engine_build::source_still_is(b, &r.root, exe))
}

fn existing_builds(a: &dyn EngineAdapter, root: &Path, facts: &HardwareFacts) -> Vec<FoundBuild> {
    let wanted = a.recommend_build(facts);
    // KVMem is never downloadable, so `recommend_build` is None; still never auto-import a vendor's package
    // that cannot run on this PC's cards. The plan preview and the automatic import both read this same set.
    let filter_by_launch = a.id() == EngineId::Kvmem;
    a.discover_existing().into_iter().filter(|f| {
        !f.root.starts_with(root)
            && (if filter_by_launch {
                install::usable_build(a.id(), facts, f.backend)
            } else {
                wanted.is_none() || install::usable_build(a.id(), facts, f.backend)
            })
    }).collect()
}

/// Threshold for PolyStrata's RAM advisory. The 11.5 GB PLE table can page from disk when RAM is scarce.
pub use plinth_engines::POLYSTRATA_FREE_RAM_BYTES;

pub fn ram_need(id: EngineId) -> Option<u64> {
    (id == EngineId::Polystrata).then_some(POLYSTRATA_FREE_RAM_BYTES)
}

/// Free RAM now (a fresh probe, not the cached hardware profile), if the engine has a need at all.
pub fn ram_now(id: EngineId) -> Option<u64> {
    ram_need(id)?;
    HardwareFacts::probe_basic().ram_free_bytes
}

/// The UI's view of the RAM need: `null` for engines without one.
pub fn ram_json(id: EngineId, free: Option<u64>) -> Value {
    let Some(need) = ram_need(id) else { return Value::Null };
    json!({ "need_gb": (gb(need) * 10.0).round() / 10.0, "free_gb": free.map(|f| (gb(f) * 10.0).round() / 10.0), "ok": free.map_or(true, |f| f >= need) })
}

/// The label for an engine's RAM figure, in words. There is no refusal: PolyStrata's 11.5 GB table is mapped and pageable, so
/// a start below the figure the verified run had is started and noted (audit row 22), by the desktop, the CLI and auto-load
/// alike. The figure stays for the label beside the engine and in the plan.
pub fn ram_label(id: EngineId, free: Option<u64>) -> Option<Coded> {
    let need = ram_need(id)?;
    let free = free?;
    (free < need).then(|| Coded::new(Code::QengRamShortfall).with("engine", label(id)).with("needed", need).with("free", free))
}

/// Install plan for an engine. NInfer is never downloaded: its "plan" is empty and says it uses an
/// existing NInfer build folder in place.
fn install_plan_for(lib: &EngLibrary, id: EngineId, facts: &HardwareFacts) -> Result<plinth_engines::install::InstallPlan, plinth_engines::Error> {
    if id == EngineId::Ninfer {
        return Ok(plinth_engines::install::InstallPlan {
            engine: id,
            items: Vec::new(),
            note: Some("NInfer is not downloaded by Plinth. Add a folder holding an existing NInfer build and import it in place.".into()),
        });
    }
    if id == EngineId::Kvmem {
        return Ok(plinth_engines::install::InstallPlan {
            engine: id,
            items: Vec::new(),
            note: Some("KVMem v0.20.poly2 is not downloaded by Plinth. Unpack the reviewed kvmem/kvmem Windows x64 package, add its folder on the Engines page and import it in place.".into()),
        });
    }
    install::plan_install_for(lib, id, facts)
}

pub struct QPlan {
    pub json: Value,
    pub big: Big,
    /// Whether `prepare` has work to do for this plan: the derived folder's state and the steps left
    /// ([`plinth_engines::types::DerivedPlan::work_left`]). The byte estimate never decides it — a Basalt pack that was checked under
    /// an older rule keeps its body, needs 0 new bytes and still has its checks run again.
    pub needs_prepare: bool,
}

/// The prepare-page refusal error keeps the original Support wording and adds only a structured native cause code
/// when the same probe already produced one (no parameters or paths are carried into the cause).
fn unsupported_error(id: EngineId, sup: &plinth_engines::Support, cause: Option<Code>) -> UiErr {
    let mut err = ui(Code::QengUnsupported, &[("engine", json!(label(id))), ("reason", json!(sup.reasons.join(" ")))], &[errors::SWITCH_LLAMACPP]);
    if let Some(code) = cause {
        err = err.with_cause(Coded::new(code));
    }
    err
}

/// The prepare plan for a Qwen4 engine. Blocking: call from `spawn_blocking`.
pub fn plan_blocking(app: &App, root: &Path, id: EngineId, model_path: &Path, facts: &HardwareFacts, free: Option<u64>, sink: &dyn Progress) -> Result<QPlan, UiErr> {
    plan_blocking_for_model(app, root, id, model_path, None, facts, free, sink)
}

/// [`plan_blocking`] with the logical library row id, so the selected PLE table is resolved for a source alias too.
pub fn plan_blocking_for_model(app: &App, root: &Path, id: EngineId, model_path: &Path, model_id: Option<&str>, facts: &HardwareFacts, free: Option<u64>, sink: &dyn Progress) -> Result<QPlan, UiErr> {
    plan_blocking_for_model_with_build(app, root, id, model_path, model_id, None, facts, free, sink)
}

/// [`plan_blocking_for_model`] with the explicit build selected in Prepare, or the active pointer when none.
pub fn plan_blocking_for_model_with_build(app: &App, root: &Path, id: EngineId, model_path: &Path, model_id: Option<&str>, build: Option<&plinth_engines::BuildRef>, facts: &HardwareFacts, free: Option<u64>, sink: &dyn Progress) -> Result<QPlan, UiErr> {
    let a = make(app, root, id)?;
    let lib = EngLibrary::new(root);
    let ModelBuildSelection { chosen, strata_unpinned: strata_default } = selected_installed_state(&lib, id, build)?;
    // Resolve the explicit PLE choice before opening the model: for a Strata GGUF with a proven missing last PLE
    // piece the model opens through that choice, and the choice is part of the approval identity below.
    let mut ple_opts = ple_options_with_model(&lib, root, model_path, model_id, a.side_inputs())?;
ple_opts.build = if strata_default { None } else { chosen.as_ref().map(|b| b.build.clone()) };
    let model = model_files_for_launch(model_path, id, ple_opts.ple_gguf.as_deref())?;
    if id == EngineId::Basalt && basalt_conversion(&model) {
        ple_opts.mmproj = basalt_vision_choice(&lib, id, &model, model_id)?;
        // The vision choice is part of the approval identity: read the projector once before the
        // plan is shown so the identity is of content, never an unapprovable preview.
        let pairing = plinth_engines::vision::resolve(model.first(), ple_opts.mmproj.as_ref());
        if let Some(projector) = pairing.file.as_deref() {
            plinth_engines::model_digest::refresh(&lib, "the vision projector", projector, sink).map_err(|e| errors::from_engines(&e))?;
        }
    }
    let strata_native = model_path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("strata"));
    let (sup, native_cause) = a.probe_model_with_cause(&model, facts);
    if sup.level == SupportLevel::Unsupported {
        let cause = if id == EngineId::Strata && strata_native { native_cause } else { None };
        return Err(unsupported_error(id, &sup, cause));
    }
    // The native Basalt pack is a model of its own. Next to a GGUF on Basalt the plan shows an offer for it (with the proof that the
    // selected GGUF is the same weights or the plain statement that it is another model); the plan itself is always the selected
    // model, for a GGUF its own conversion. The offer never changes what is prepared or started.
    let basalt_native = id == EngineId::Basalt && plinth_engines::basalt::native_pack::is_model(&lib, &model);
    let offer = if id == EngineId::Basalt && !basalt_native {
        plinth_engines::basalt::native_pack::offer(&lib, &model, free, true, sink).map_err(|e| errors::from_engines(&e))?
    } else {
        None
    };
    let offer_json = match (&offer, basalt_native) {
        (Some(offer), _) => {
            let (same, ready) = (offer.same_model, offer.plan.ready);
            let mut v = offer.plan.json();
            let entry = plinth_engines::basalt::native_pack::installed_model(&lib);
            let map = v.as_object_mut().expect("an object");
            map.insert("recommended".into(), json!(true));
            map.insert("model_name".into(), json!(plinth_engines::basalt::native_pack::MODEL_NAME));
            map.insert("model_repo".into(), json!(plinth_engines::basalt::native_pack::REPO));
            map.insert("model_file".into(), json!(plinth_engines::basalt::native_pack::FILE));
            map.insert("same_model".into(), json!(same));
            map.insert("selected".into(), json!(false));
            map.insert("state".into(), json!(if ready { "ready" } else { "missing" }));
            map.insert("model_path".into(), entry.as_ref().map_or(Value::Null, |p| json!(p.to_string_lossy())));
            let target = offer.plan.target.parent().map(|d| d.to_path_buf()).unwrap_or_else(|| root.to_path_buf());
            map.insert("confirm".into(), Big { download_bytes: offer.plan.download_bytes, write_bytes: offer.plan.write_bytes, target, ledger_root: root.to_path_buf(), free_bytes: free }.json());
            v
        }
        (None, true) => {
            let pack = model.first().to_path_buf();
            let entry = plinth_engines::basalt::native_pack::installed_model(&lib);
            // The pack's own bytes: a pack Plinth published is described by the published values; any other pack by its own file
            // name, size and recorded digest (or none), with `unverified` saying Plinth cannot confirm them. Either way the plan
            // is the pack as it is, and Basalt decides at load.
            let verified = plinth_engines::basalt::native_pack::is_verified(&lib, &model);
            let name = pack.file_name().and_then(|n| n.to_str()).unwrap_or("pack.basalt");
            let sha = plinth_engines::model_digest::known(&lib, &pack);
            json!({
                "recommended": true, "selected": true, "state": "ready", "route": "none",
                "unverified": !verified,
                "model_name": model.name,
                "model_repo": if verified { json!(plinth_engines::basalt::native_pack::REPO) } else { Value::Null },
                "model_file": name,
                "model_path": entry.map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| pack.to_string_lossy().into_owned()),
                "size_bytes": std::fs::metadata(&pack).map(|m| m.len()).unwrap_or(model.total_bytes),
                "sha256": sha,
            })
        }
        (None, false) => Value::Null,
    };
    let ip = install_plan_for(&lib, id, facts).map_err(|e| errors::from_engines(&e))?;
    let installed: Vec<InstalledBuild> = if strata_default {
        installed_for(a.as_ref(), facts)
    } else {
        match &chosen {
            Some(b) => vec![b.clone()],
            None => installed_for(a.as_ref(), facts),
        }
    };
    let mut planned_chosen = if strata_default { None } else { chosen.clone() };
    let found = if installed.is_empty() { existing_builds(a.as_ref(), root, facts) } else { vec![] };
    let linkable = !found.is_empty();
    if id == EngineId::Ninfer && installed.is_empty() && !linkable {
        return Err(ui(Code::QengNinferMissing, &[("engine", json!(label(id)))], &[errors::GO_ENGINES]));
    }
    if id == EngineId::Kvmem && installed.is_empty() && !linkable {
        return Err(ui(Code::QengKvmemMissing, &[("engine", json!(label(id)))], &[errors::GO_ENGINES]));
    }
    let install_bytes = if installed.is_empty() && !linkable { ip.download_bytes() } else { 0 };
    let mut steps: Vec<Value> = vec![];
    #[allow(unused_assignments)]
    let (mut write_bytes, mut derived_json) = (0u64, Value::Null);
    let mut needs_prepare = false;
    // One coded warning for a model outside the verified set (worded by the UI in both languages) and the plain engine
    // warnings that give the details. None of them refuses the plan: the engine decides at start.
    let mut warnings: Vec<Value> = Vec::new();
    if !sup.warnings.is_empty() {
        warnings.push(Coded::new(Code::QengModelUnverified).with("engine", label(id)).to_json());
    }
    // A GGUF on Basalt is converted first and runs slower than a native pack: the user is told so next to the engine choice and on
    // the approval card, every time, also when the converted pack is already there and reused. A native pack gets no such notice;
    // a native pack whose bytes Plinth did not publish gets the unverified notice instead, worded in both languages. Neither
    // notice blocks anything.
    let mut notices = if id == EngineId::Basalt { basalt::notice::gguf_notices(&model) } else { Vec::new() };
    if basalt_native && !plinth_engines::basalt::native_pack::is_verified(&lib, &model) {
        let pack = model.first();
        let size = std::fs::metadata(pack).map(|m| m.len()).unwrap_or(model.total_bytes);
        notices.push(plinth_engines::basalt::native_pack::unverified_coded(pack, size, plinth_engines::model_digest::known(&lib, pack).as_deref()));
    }
    let mut exact = false;
    // The PLE table the person chose for this model (issue #62), resolved above before the model open, when Strata's
    // GGUF route would read one: the plan, the conversion and the start all use it.
    // the identity of the model's files, whether or not an engine is installed: the approval is of the files, not of a build
    // (including the selected PLE table when Strata's GGUF route reads one outside the model's own shards)
    let inputs = if id == EngineId::Strata {
        identity_now_with_ple(&lib, &model, ple_opts.ple_gguf.as_deref())?
    } else {
        identity_now_for_engine(&lib, &model, id, ple_opts.mmproj.as_ref())?
    };
    if !installed.is_empty() {
        let plan: PrepPlan = a.plan_for_hardware(&model, &ple_opts, facts).map_err(|e| errors::from_engines(&e))?;
        if strata_default {
            // Carry forward the exact build the plan chose; never substitute another installed build.
            planned_chosen = a.installed().into_iter().find(|b| b.build == plan.build.build);
            if planned_chosen.is_none() {
                return Err(ui(Code::NoBuild, &[("engine", json!(label(id)))], &[]));
            }
        }
        steps = plan.steps.iter().map(|s| json!(s)).collect();
        warnings.extend(plan.warnings.iter().filter(|w| !sup.warnings.contains(w)).map(|w| json!(w)));
        exact = plan.derived.as_ref().is_none_or(|d| d.state == "ready" || d.write_exact);
        if let Some(d) = &plan.derived {
            let need = if d.state == "ready" { 0 } else { d.needs_bytes };
            write_bytes = need;
            // the state and the steps decide whether there is work; the bytes are only the cap and the text
            needs_prepare = d.work_left();
                        derived_json = json!({ "dir": d.dir.to_string_lossy(), "fingerprint": d.fingerprint, "state": d.state, "needs_bytes": d.needs_bytes, "write_exact": d.write_exact, "written_bytes": d.written_bytes, "free_bytes": d.free_bytes, "steps": d.conversion_steps });
        } else {
            write_bytes = plan.extra_disk_bytes;
        }
    } else {
        warnings.extend(sup.warnings.iter().skip(1).map(|w| json!(w)));
        steps.push(if linkable { mp(Code::QengStepInstallLink, &[("engine", json!(label(id)))]) } else { mp(Code::QengStepInstallDl, &[("engine", json!(label(id))), ("size", json!(install_bytes))]) });
        if basalt_native {
            // The selected model is the pack itself: there is nothing to convert (this only plans it as it is). A published
            // pack is checked against its SHA-256; any other pack is started as it is, and Basalt decides at load.
            write_bytes = 0;
            needs_prepare = false;
            steps.push(json!(if plinth_engines::basalt::native_pack::is_verified(&lib, &model) {
                "Run the native Basalt pack as it is (its published SHA-256 is checked); nothing is converted."
            } else {
                "Run this Basalt pack as it is; Plinth did not publish these bytes, so it starts what is there and Basalt decides at load."
            }));
        } else if id == EngineId::Ninfer {
            // NInfer runs the native pack in place with the existing build: importing the
            // discovered build writes no derived files, so do not show the GGUF estimate.
            write_bytes = 0;
            needs_prepare = false;
            exact = true;
            steps.push(json!("Run the native NInfer model in place; nothing is copied or converted."));
        } else if id == EngineId::Kvmem {
            // KVMem reads the GGUF in place through the discovered package; no derived files.
            write_bytes = 0;
            needs_prepare = false;
            exact = true;
            steps.push(json!("Run the GGUF in place through the discovered KVMem package; nothing is copied or converted."));
        } else {
            write_bytes = estimated_write(&lib, id, &model);
            // no build yet, so nothing can be planned: the estimate is the only sign of work, and the run plans again after the install
            needs_prepare = write_bytes > 0;
            steps.push(m(Code::QengStepSizesApprox));
        }
    }
    let big = Big { download_bytes: install_bytes, write_bytes, target: root.to_path_buf(), ledger_root: root.to_path_buf(), free_bytes: free };
    let mut problems: Vec<Value> = vec![];
    if let Some(f) = free {
        let need = install_bytes + write_bytes + plinth_engines::convert::SPACE_MARGIN;
        if f < need {
            problems.push(mp(Code::PlanDiskLow, &[("drive", json!(root.to_string_lossy().chars().next().unwrap_or('D').to_ascii_uppercase().to_string())), ("free", json!(f)), ("needed", json!(need))]));
        }
    }
    // The RAM figure is a label, not a problem: the table is pageable and the engine decides (audit row 22).
    let free_ram = ram_now(id);
    let ram = ram_json(id, free_ram);
    let json = json!({
        "ram": ram,
        "engine": id.as_str(), "engine_name": label(id), "needs_convert": needs_prepare,
        "support": { "level": level(sup.level), "reasons": sup.reasons },
        "engine_install": {
            "needed": installed.is_empty(), "label": installed.first().map(|b| b.build.clone()).or_else(|| a.recommend_build(facts)).map(|b| format!("{} {} · {}", label(id), b.version, b.backend.label())).unwrap_or_else(|| label(id).to_string()),
            "size_mb": install_bytes / 1_000_000, "link_existing": found.first().map(|f| f.root.to_string_lossy().into_owned()),
            "parts": ip.items.iter().map(|i| json!({ "name": i.name, "label": i.label, "bytes": i.assets.iter().map(|x| x.size).sum::<u64>(), "present": i.present })).collect::<Vec<_>>(),
            "note": ip.note,
        },
        "selected_build": planned_chosen.as_ref().map(selected_build_entry_json),
        "derived": derived_json, "write_gb": gb(write_bytes), "write_exact": exact, "model_gb": gb(model.total_bytes), "native": strata_native,
        // The native Basalt pack as a model of its own, offered next to this plan (never used in its place): the route to get it, the
        // exact bytes and the confirm block, the library entry it becomes, and whether the selected GGUF is proven to be the same
        // weights (`same_model`) or the offer says plainly that it is another model (SC117 abliterated). `selected` is true only when
        // this plan *is* the native pack model and no GGUF is being prepared.
        "native_pack": offer_json,
        // the identity of the model files the user approves, the same with or without an engine installed: a GGUF model by the
        // digests Plinth holds for it, a native pack by its pack, its PLE table and its four tokenizer files. Only an identity of
        // content (`hashed`) can be approved; the run holds the files to it at every step, and the start too.
        "inputs": inputs,
        "ple_table": ple_opts.ple_gguf.as_ref().map(|p| p.to_string_lossy().into_owned()),
        "steps_detail": steps, "warnings": warnings, "problems": problems, "notices": notices,
    });
    Ok(QPlan { json, big, needs_prepare })
}

/// Progress that forwards events and answers `cancelled()` from the task controls.
struct Sink<F: Fn(&ProgressEvent) + Send + Sync> {
    ctl: Arc<TaskCtl>,
    f: F,
}

impl<F: Fn(&ProgressEvent) + Send + Sync> Progress for Sink<F> {
    fn event(&self, ev: ProgressEvent) {
        (self.f)(&ev)
    }
    fn cancelled(&self) -> bool {
        self.ctl.cancelled.load(Ordering::SeqCst)
    }
}

fn pct_of(e: &ProgressEvent) -> f64 {
    e.total_bytes.filter(|t| *t > 0).map(|t| (e.done_bytes as f64 / t as f64).clamp(0.0, 1.0)).unwrap_or(0.0)
}

/// Make sure a build is in the library: already there, hardlinked from an existing one, or downloaded (pinned and hash-checked).
fn ensure_installed(app: &Arc<App>, h: &AppHandle, root: &Path, id: EngineId, facts: &HardwareFacts, approved_bytes: u64, selected: Option<&plinth_engines::BuildRef>, sink: &dyn Progress) -> Result<InstalledBuild, plinth_engines::Error> {
    let a = make(app, root, id).map_err(|u| plinth_engines::Error::Unsupported(u.english()))?;
    let lib = EngLibrary::new(root);
    let selection = plinth_engines::engine_build::selected_build_state(&lib, id, selected);
    if let Some(b) = selection.build {
        return Ok(b);
    }
    if selected.is_some() || !selection.active_absent {
        return Err(plinth_engines::Error::NoBuild { engine: label(id).into() });
    }
    if id == EngineId::Ninfer {
        if let Some(f) = existing_builds(a.as_ref(), root, facts).into_iter().next() {
            return a.import(&f, sink);
        }
        return Err(plinth_engines::Error::Unsupported("NInfer is not downloaded by Plinth. Add a folder holding an existing NInfer build on the Engines page.".into()));
    }
    if id == EngineId::Kvmem {
        if let Some(f) = existing_builds(a.as_ref(), root, facts).into_iter().next() {
            return a.import(&f, sink);
        }
        return Err(plinth_engines::Error::Unsupported("KVMem is not downloaded by Plinth. Add the folder of an unpacked kvmem/kvmem v0.20.poly2 Windows package on the Engines page and import it in place.".into()));
    }
    if let Some(f) = existing_builds(a.as_ref(), root, facts).into_iter().next() {
        app.log(h, "info", "engines", format!("Found {} {} on this PC ({}); linking it instead of downloading", label(id), f.version, f.root.display()));
        match a.import(&f, sink) {
            Ok(b) => return Ok(b),
            Err(plinth_engines::Error::Cancelled) => return Err(plinth_engines::Error::Cancelled),
            Err(e @ plinth_engines::Error::ImportConflict(_)) => return Err(e),
            Err(e) => {
                // The folder cannot be linked as it is (for example the engine part without its Python part). Fall back to the
                // pinned download, but only when that is small enough not to need the user's confirmation.
                let dl = install_plan_for(&EngLibrary::new(root), id, facts).map(|p| p.download_bytes()).unwrap_or(u64::MAX);
                if dl > guard::CONFIRM_DOWNLOAD_BYTES {
                    return Err(e);
                }
                app.log(h, "warn", "engines", format!("The {} on this PC cannot be linked as it is ({e}). Downloading the pinned version instead ({:.0} MB, every file hash-checked)", label(id), dl as f64 / 1e6));
            }
        }
    }
    let build = install::download_build(a.as_ref(), facts)?;
    let bytes = install_plan_for(&EngLibrary::new(root), id, facts)?.download_bytes();
    if bytes > approved_bytes.max(guard::CONFIRM_DOWNLOAD_BYTES) {
        return Err(plinth_engines::Error::Unsupported(format!("{} now needs a {} download ({bytes} bytes). Reopen the install plan and confirm the current package.", id.label(), build.backend.label())));
    }
    app.log(h, "info", "engines", format!("Downloading and installing {} (pinned version, every file hash-checked)", label(id)));
    a.install(&build, sink)
}

/// The existing engine install page's Strata path: pick the explicit Engine and
/// Control packages from the trusted Strata feed, install them through the
/// verified host, then register, reopen and recheck their out-of-package pair.
fn ensure_verified_strata_installed(app: &Arc<App>, h: &AppHandle, root: &Path, facts: &HardwareFacts, approved_bytes: u64, selected: Option<&plinth_engines::BuildRef>, sink: &dyn Progress) -> Result<InstalledBuild, plinth_engines::Error> {
    let a = make(app, root, EngineId::Strata).map_err(|u| plinth_engines::Error::Unsupported(u.english()))?;
    let lib = EngLibrary::new(root);
    let selection = plinth_engines::engine_build::selected_build_state(&lib, EngineId::Strata, selected);
    if let Some(b) = selection.build {
        return Ok(b);
    }
    if selected.is_some() || !selection.active_absent {
        return Err(plinth_engines::Error::NoBuild { engine: label(EngineId::Strata).into() });
    }
    if let Some(b) = installed_for(a.as_ref(), facts).into_iter().next() {
        return Ok(b);
    }
    if let Some(f) = existing_builds(a.as_ref(), root, facts).into_iter().next() {
        app.log(h, "info", "engines", format!("Found {} {} on this PC ({}); linking it instead of downloading", label(EngineId::Strata), f.version, f.root.display()));
        match a.import(&f, sink) {
            Ok(b) => return Ok(b),
            Err(plinth_engines::Error::Cancelled) => return Err(plinth_engines::Error::Cancelled),
            Err(e @ plinth_engines::Error::ImportConflict(_)) => return Err(e),
            Err(e) => app.log(h, "warn", "engines", format!("The {} on this PC cannot be linked as it is ({e}); installing verified packages instead", label(EngineId::Strata))),
        }
    }
    let build = install::download_build(a.as_ref(), facts)?;
    let updater = super::engupd::make_updater(app.as_ref(), root).map_err(|u| plinth_engines::Error::Unsupported(u.english()))?;
    let offer = updater.trusted_strata_pair_offer(build.backend, false)?;
    let plan = plinth_engines::strata::package_host::plan_verified_strata_pair(&updater, &offer)
        .map_err(|e| plinth_engines::Error::Unsupported(e.to_string()))?;
    let needed = plan.download_bytes;
    if needed > approved_bytes.max(guard::CONFIRM_DOWNLOAD_BYTES) {
        return Err(plinth_engines::Error::Unsupported(format!("{} now needs a {} verified package download ({} bytes). Reopen the install plan and confirm the current package.", label(EngineId::Strata), build.backend.label(), needed)));
    }
    app.log(h, "info", "engines", format!("Installing Strata verified packages from the trusted feed: {} + {}", offer.control.source.name, offer.engine.source.name));
    let installed = plinth_engines::strata::package_host::install_verified_strata_pair(&updater, &offer, sink)
        .map_err(|e| plinth_engines::Error::Unsupported(e.to_string()))?;
    if let Some(warning) = installed.warning {
        app.log(h, "warn", "engines", format!("Strata pair registration warning: {warning}"));
    }
    app.log(h, "info", "engines", format!("Strata verified pair registered and reopened at {}", installed.build.root.display()));
    Ok(installed.build)
}

/// Watches what the run writes. Past the room the library has left under `PLINTH_MAX_NEW_BYTES` it cancels the task and says
/// why. `engines/` is not watched: an engine build is usually hardlinked from an existing one (no new bytes, but the file sizes
/// would be counted); the runtime budget (`.budget.json`) and `downloads/` cover the engine downloads.
/// The limit is the library's total over all runs, so the room is what the ledger left when the run started: this run's growth
/// is held to that, which is the same rule `plinth_runtime::budget` applies to every step.
/// The watchdog stops with the guard that holds it.
pub struct Watch(tokio::task::JoinHandle<()>);
impl Drop for Watch {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub async fn spawn_watchdog(root: PathBuf, ctl: Arc<TaskCtl>) -> Option<Watch> {
    let cap = guard::max_new_bytes()?;
    let ledger = plinth_runtime::budget::Budget::new(&root, cap);
    Some(watch_budget(root, ctl, ledger).await)
}

pub(super) async fn watch_budget(root: PathBuf, ctl: Arc<TaskCtl>, ledger: plinth_runtime::budget::Budget) -> Watch {
    let dirs = ["downloads", "components", "derived"].map(|d| root.join(d));
    let is_cas_link = plinth_runtime::Library::staged_cas_link_filter(&root);
    let measure = move || dirs.iter().map(|d| guard::dir_bytes_except(d, &is_cas_link)).sum::<u64>();
    // Take the baseline before the caller starts writing files.
    let (room, base) = {
        let measure = measure.clone();
        tokio::task::spawn_blocking(move || (ledger.remaining().unwrap_or(0), measure())).await.unwrap_or_default()
    };
    Watch(tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let now = tokio::task::spawn_blocking(measure.clone()).await.unwrap_or(0);
            let grown = now.saturating_sub(base);
            ctl.written.store(grown, Ordering::SeqCst);
            if grown > room {
                ctl.guard_hit.store(true, Ordering::SeqCst);
                ctl.cancelled.store(true, Ordering::SeqCst);
                return;
            }
        }
    }))
}

/// The whole run for a Qwen4 engine: check, install the engine if needed, convert, launch.
pub async fn run(app: Arc<App>, h: AppHandle, task: String, plan: PlanRec, mode: String, ctl: Arc<TaskCtl>) {
    let Some(id) = engine_id(&plan.engine) else { return };
    let root = plan.library_root.clone();
    let name = label(id);
    app.log(&h, "info", "prepare", format!("Preparing {} with {name} (task {task})", plan.repo));
    ev(&h, &task, "check", "running", json!({ "message": m(Code::PrepChecking) }));
    let hw = app.refresh_hardware().await;
    let facts = engine_facts(&hw);
    let selected_build: Option<plinth_engines::BuildRef> = plan_selected_build(&plan.json);
    let confirmed_download = plan.json["confirm"]["download_bytes"].as_u64().unwrap_or(0);
    let confirmed_write = plan.json["confirm"]["write_bytes"].as_u64().unwrap_or(0);
    let write_cap = approved_write_cap(&plan.json);
    let _watch = spawn_watchdog(root.clone(), ctl.clone()).await;
    let revision = plinth_hub::probe::is_commit(&plan.revision).then_some(plan.revision.as_str());
    // Retain both the exact source selection and its redirected launch identity.
    let exact_row = revision.is_none() && plan.json["source_exact_row"].as_bool() == Some(true);
    let exact_row_id = if exact_row {
        plan.json["library_id"].as_str().map(str::trim).filter(|id| !id.is_empty()).map(str::to_owned)
    } else {
        None
    };
    let allow_missing_last = id == plinth_engines::EngineId::Strata;
    let resolved_row = if exact_row {
        let (r2, repo2, rev2, file2, id2) = (root.clone(), plan.repo.clone(), plan.revision.clone(), plan.file_label.clone(), exact_row_id.clone());
        tokio::task::spawn_blocking(move || match id2 {
            Some(id) if allow_missing_last => super::library::resolve_listed_model_file_allowing_missing_last(&r2, &repo2, None, &file2, &id, super::library::ShardCheck::Fresh),
            Some(id) => super::library::resolve_listed_model_file(&r2, &repo2, None, &file2, &id, super::library::ShardCheck::Fresh),
            None => super::library::resolve_model_file_with(&r2, &repo2, Some(&rev2), &file2, true, super::library::ShardCheck::Fresh),
        })
        .await
        .ok()
        .flatten()
    } else {
        None
    };
    let path = match revision {
        Some(revision) => super::library::find_pinned_model_path(&root, &plan.repo, revision, &plan.file_label),
        None if exact_row => resolved_row.as_ref().map(|choice| choice.path.clone()),
        // Existing plans keep their non-commit folder lookup; a different revision is never substituted.
        None => {
            let (r2, repo2, rev2, file2) = (root.clone(), plan.repo.clone(), plan.revision.clone(), plan.file_label.clone());
            tokio::task::spawn_blocking(move || {
                super::library::find_model_path_at_with(&r2, &repo2, Some(&rev2), &file2, super::library::ShardCheck::Fresh)
            })
            .await
            .ok()
            .flatten()
        }
    };
    let model_path = match path {
        Some(p) => p,
        None => {
            ev_err(&h, &task, "check", &ui(Code::QengModelMissing, &[], &[errors::GO_MODELS]));
            return;
        }
    };
    // The listing's exact file id for the row this plan names, when it is not a commit row: the start reads that row
    // and never another folder of the repository (the same identity the row click carries).
    let legacy_library_id = (revision.is_none() && !exact_row).then(|| {
        super::hub::split_model_path(&root, &model_path).map(|(_, _, id)| id)
            .or_else(|| plinth_engines::manage::model_id_of_file(&EngLibrary::new(&root), &model_path))
    }).flatten();
    let launch_target = resolved_row.as_ref().and_then(|choice| choice.launch_target(&plan.repo));
    let model_id = launch_target.as_ref().map(|(_, id)| id.clone()).or_else(|| legacy_library_id.clone());
    // The files the user approved are the files this run works on, held to the identity in the plan at every step below. A run
    // without an approval of content (a plan made by something that did not resolve it) does not start.
    let model_stem = model_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let approved = match check_approvable(&plan.json, &model_stem) {
        Ok(a) => a,
        Err(u) => {
            ev_err(&h, &task, "check", &u);
            return;
        }
    };
    if let Err(u) = held(&root, &model_path, id, model_id.as_deref(), &approved).await {
        ev_err(&h, &task, "check", &u);
        return;
    }
    ev(&h, &task, "check", "done", json!({ "message": m(Code::PrepCheckDone) }));

    // 2. engine
    ev(&h, &task, "download", "running", json!({ "message": mp(Code::QengChecking, &[("name", json!(name))]), "pct": 0.0 }));
    let ins = {
        let (a2, h2, r2, t2, c2) = (app.clone(), h.clone(), root.clone(), task.clone(), ctl.clone());
        let facts = facts.clone();
        let selected = selected_build.clone();
        tokio::task::spawn_blocking(move || {
            let (h3, t3) = (h2.clone(), t2.clone());
            let sink = Sink {
                ctl: c2,
                f: move |e: &ProgressEvent| {
                    ev(&h3, &t3, "download", "running", json!({ "message": mp(Code::QengInstalling, &[("name", json!(name)), ("detail", json!(e.message.clone().unwrap_or_else(|| e.task.clone())))]), "file": e.task, "bytes_done": e.done_bytes, "bytes_total": e.total_bytes, "pct": pct_of(e) }));
                },
            };
            ensure_installed(&a2, &h2, &r2, id, &facts, confirmed_download, selected.as_ref(), &sink)
        })
        .await
    };
    let stopped = |ctl: &TaskCtl| ctl.cancelled.load(Ordering::SeqCst);
    match ins {
        Ok(Ok(_)) => {}
        Ok(Err(plinth_engines::Error::Cancelled)) => return end_cancelled(&app, &h, &root, &task, "download", &ctl),
        Ok(Err(e)) => {
            let u = errors::from_engines(&e);
            app.log(&h, "error", "engines", format!("Installing {name} failed: {e}"));
            ev_err(&h, &task, "download", &u);
            return;
        }
        Err(e) => {
            ev_err(&h, &task, "download", &ui(Code::InternalError, &[("detail", json!(e.to_string()))], &[errors::OPEN_LOGS]));
            return;
        }
    }
    if stopped(&ctl) {
        return end_cancelled(&app, &h, &root, &task, "download", &ctl);
    }
    ev(&h, &task, "download", "done", json!({ "pct": 1.0, "message": mp(Code::QengReady, &[("name", json!(name))]) }));
    // the same files as were approved, now that the engine is installed (the first install takes a while, and it is no reason
    // to take other files)
    if let Err(u) = held(&root, &model_path, id, model_id.as_deref(), &approved).await {
        ev_err(&h, &task, "convert", &u);
        return;
    }

    // 3. convert (plan again now that a build exists: the sizes are exact)
    ev(&h, &task, "convert", "running", json!({ "message": m(Code::QengConvertPreparing), "pct": 0.0 }));
    let planned = {
        let (a2, r2, m2, f2, free, mid) = (app.clone(), root.clone(), model_path.clone(), facts.clone(), super::hw::free_bytes_for(&hw, &root), model_id.clone());
        let selected = selected_build.clone();
        tokio::task::spawn_blocking(move || plan_blocking_for_model_with_build(&a2, &r2, id, &m2, mid.as_deref(), selected.as_ref(), &f2, free, &plinth_engines::NoProgress)).await
    };
    let qp = match planned {
        Ok(Ok(q)) => q,
        Ok(Err(u)) => {
            ev_err(&h, &task, "convert", &u);
            return;
        }
        Err(e) => {
            ev_err(&h, &task, "convert", &ui(Code::InternalError, &[("detail", json!(e.to_string()))], &[]));
            return;
        }
    };
    if qp.big.write_bytes > confirmed_write.saturating_add(100_000_000) {
        let u = ui(Code::QengWriteChanged, &[("confirmed", json!(confirmed_write)), ("now", json!(qp.big.write_bytes))], &[errors::REPREPARE_RETRY]);
        ev_err(&h, &task, "convert", &u);
        return;
    }
    if let Some(r) = qp.big.refused() {
        ev_err(&h, &task, "convert", &UiErr::new(r, &[]));
        return;
    }
    // What is left to do decides whether `prepare` runs — the derived folder's state and its steps, never the size estimate: an
    // older-rule Basalt pack keeps its body, needs 0 new bytes and still has its checks run again.
    let need_convert = qp.needs_prepare;
    if need_convert {
        app.log(
            &h,
            "info",
            "prepare",
            if qp.big.write_bytes > 0 {
                format!("Converting for {}: about {:.1} GB into {}", name, gb(qp.big.write_bytes), qp.json["derived"]["dir"].as_str().unwrap_or(""))
            } else {
                format!("Checking the converted files of {} again under the current rule, in {} (the files are kept; nothing is converted again)", name, qp.json["derived"]["dir"].as_str().unwrap_or(""))
            },
        );
    }
    let (a2, r2, m2, c2, h2, t2, approved2, mid) = (app.clone(), root.clone(), model_path.clone(), ctl.clone(), h.clone(), task.clone(), approved.clone(), model_id.clone());
    let selected = selected_build.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<bool, plinth_engines::Error> {
        let sink = Sink {
            ctl: c2,
            f: move |e: &ProgressEvent| {
                ev(&h2, &t2, "convert", "running", json!({ "message": e.message.clone().unwrap_or_else(|| e.task.clone()), "file": e.task, "bytes_done": e.done_bytes, "bytes_total": e.total_bytes, "pct": pct_of(e) }));
            },
        };
        prepare_step_for_model_with_build(&a2, &r2, id, &m2, mid.as_deref(), selected.as_ref(), &facts, &approved2, write_cap, &sink)
    })
    .await;
    match res {
        Ok(Ok(true)) => ev(&h, &task, "convert", "done", json!({ "pct": 1.0, "message": m(Code::QengConvertDone) })),
        Ok(Ok(false)) => {
            // nothing is converted and what is reused is only the one that belongs to these files: they are still the approved ones
            if let Err(u) = held(&root, &model_path, id, model_id.as_deref(), &approved).await {
                ev_err(&h, &task, "convert", &u);
                return;
            }
            ev(&h, &task, "convert", "skipped", json!({ "message": m(Code::QengConvertReuse) }));
        }
        Ok(Err(plinth_engines::Error::Cancelled)) => return end_cancelled(&app, &h, &root, &task, "convert", &ctl),
        Ok(Err(e)) => {
            app.log(&h, "error", "prepare", format!("Conversion failed: {e}"));
            ev_err(&h, &task, "convert", &errors::from_engines(&e));
            return;
        }
        Err(e) => {
            ev_err(&h, &task, "convert", &ui(Code::InternalError, &[("detail", json!(e.to_string()))], &[]));
            return;
        }
    }

    // 4. launch
    if mode == "prepare_and_start" {
        ev(&h, &task, "launch", "running", json!({ "message": mp(Code::PrepStarting, &[("name", json!(plan.repo.rsplit('/').next().unwrap_or("")))]) }));
        // the start is held to the approved files too: it looks the model up again by name, and a file put there since is refused
        // the parameter set the tuning screen saved for this file, exactly as the Studio's Start passes it: a set
        // saved before the download is the one this first start uses, and a launch file or profile still wins
        let (file, library_id) = match launch_target.as_ref() {
            Some((file, id)) => (*file, Some(id.as_str())),
            None if exact_row => {
                ev_err(&h, &task, "launch", &ui(Code::QengModelMissing, &[], &[errors::GO_MODELS]));
                return;
            }
            None => (plan.file_label.as_str(), legacy_library_id.as_deref()),
        };
        let preset = super::settings::saved_preset(&app, &plan.repo, file);
        match super::engine::start_instance_approved_with_build(&app, &h, &plan.repo, file, id.as_str(), preset, None, Some(approved.clone()), revision, library_id, selected_build.as_ref()).await {
            Ok(()) => ev(&h, &task, "launch", "done", json!({ "message": m(Code::PrepReady), "finished": true })),
            Err(u) => ev_err(&h, &task, "launch", &u),
        }
    } else {
        ev(&h, &task, "launch", "ready", json!({ "message": m(Code::PrepReadyAnytime), "finished": true }));
    }
}

/// [`hold_to_approved`] off the async thread.
async fn held(root: &Path, model_path: &Path, engine: EngineId, model_id: Option<&str>, approved: &plinth_engines::types::InputIdentity) -> Result<(), UiErr> {
    let (r, p, a, mid) = (root.to_path_buf(), model_path.to_path_buf(), approved.clone(), model_id.map(str::to_owned));
    tokio::task::spawn_blocking(move || hold_to_approved_for_model(&r, &p, engine, mid.as_deref(), Some(&a))).await.map_err(|e| ui(Code::InternalError, &[("detail", json!(e.to_string()))], &[]))?
}

/// The convert step of a run, blocking. Plans again now that a build exists, reads the model files Plinth has no digest for (the sink
/// shows them) and holds them to the identity the user approved; then carries the plan out **when there is work to do** — the derived
/// folder's state and its steps ([`plinth_engines::types::DerivedPlan::work_left`]), never the byte count: a Basalt pack checked under an
/// older rule keeps its body, needs 0 new bytes and still has its checks run again. Returns whether `prepare` ran.
/// The launch options a plan for `model_path` is made with: the PLE table a plain launch of this
/// model resolves (the saved model setting, else the launch file / default profile the start reads,
/// issue #62), when the engine reads one. The model id is looked up below or referenced by the
/// library; a file outside it has no saved choice. An unreadable or invalid choice is left to the
/// plan/start refusal, which names it — the plan is never made with a different file silently.
pub(crate) fn ple_options(lib: &EngLibrary, root: &Path, model_path: &Path, side: plinth_engines::adapter::SideInputs) -> Result<LaunchOptions, UiErr> {
    ple_options_with_model(lib, root, model_path, None, side)
}

pub(crate) fn ple_options_with_model(lib: &EngLibrary, root: &Path, model_path: &Path, model_id: Option<&str>, side: plinth_engines::adapter::SideInputs) -> Result<LaunchOptions, UiErr> {
    ple_options_for_profile_with_model(lib, root, model_path, model_id, side, None)
}

/// [`ple_options`] for an explicit named profile (or the plain launch when `profile` is `None`): a named profile
/// resolves its own PLE choice without reading a malformed ordinary launch file or a broken default profile.
pub(crate) fn ple_options_for_profile(lib: &EngLibrary, root: &Path, model_path: &Path, side: plinth_engines::adapter::SideInputs, profile: Option<&str>) -> Result<LaunchOptions, UiErr> {
    ple_options_for_profile_with_model(lib, root, model_path, None, side, profile)
}

pub(crate) fn ple_options_for_profile_with_model(lib: &EngLibrary, root: &Path, model_path: &Path, model_id: Option<&str>, side: plinth_engines::adapter::SideInputs, profile: Option<&str>) -> Result<LaunchOptions, UiErr> {
    let mut opts = LaunchOptions::default();
    if let Some(p) = effective_ple_for_profile_with_id(lib, root, model_path, model_id, EngineId::Strata, side, profile, None)? {
        opts.ple_gguf = Some(p);
    }
    Ok(opts)
}

pub(crate) fn prepare_step(
    app: &Arc<App>,
    root: &Path,
    id: EngineId,
    model_path: &Path,
    facts: &HardwareFacts,
    approved: &plinth_engines::types::InputIdentity,
    write_cap: u64,
    sink: &dyn Progress,
) -> Result<bool, plinth_engines::Error> {
    prepare_step_for_model(app, root, id, model_path, None, facts, approved, write_cap, sink)
}

pub(crate) fn prepare_step_for_model(
    app: &Arc<App>,
    root: &Path,
    id: EngineId,
    model_path: &Path,
    model_id: Option<&str>,
    facts: &HardwareFacts,
    approved: &plinth_engines::types::InputIdentity,
    write_cap: u64,
    sink: &dyn Progress,
) -> Result<bool, plinth_engines::Error> {
    prepare_step_for_model_with_build(app, root, id, model_path, model_id, None, facts, approved, write_cap, sink)
}

pub(crate) fn prepare_step_for_model_with_build(
    app: &Arc<App>,
    root: &Path,
    id: EngineId,
    model_path: &Path,
    model_id: Option<&str>,
    build: Option<&plinth_engines::BuildRef>,
    facts: &HardwareFacts,
    approved: &plinth_engines::types::InputIdentity,
    write_cap: u64,
    sink: &dyn Progress,
) -> Result<bool, plinth_engines::Error> {
    let a = make(app, root, id).map_err(|u| plinth_engines::Error::Unsupported(u.english()))?;
    let lib = EngLibrary::new(root);
let selection = plinth_engines::engine_build::selected_build_state(&lib, id, build);
    if selection.build.is_none() && (build.is_some() || !selection.active_absent) {
        return Err(plinth_engines::Error::NoBuild { engine: label(id).into() });
    }
    let strata_default = id == EngineId::Strata && build.is_none() && selection.active_absent;
    let chosen = selection.build;
    let mut ple_opts = ple_options_with_model(&lib, root, model_path, model_id, a.side_inputs())
        .map_err(|u| plinth_engines::Error::Unsupported(u.english()))?;
    ple_opts.build = if strata_default { None } else { chosen.as_ref().map(|b| b.build.clone()) };
    let model = model_files_for_launch(model_path, id, ple_opts.ple_gguf.as_deref()).map_err(|u| plinth_engines::Error::Unsupported(u.english()))?;
    ple_opts.mmproj = basalt_vision_choice(&lib, id, &model, model_id)
        .map_err(|u| plinth_engines::Error::Unsupported(u.english()))?;
    let plan = a.plan_for_hardware(&model, &ple_opts, facts)?;
    // The files must be the ones the user approved, by content. A file Plinth holds no digest for (it changed since it was read) is
    // read once (the sink shows the file and its size), and its digest is then compared with the approved one. The plan is not used
    // before that.
    let mut plan = a.resolve_inputs(plan, sink)?;
    plinth_engines::qwen4::check_against_approved(approved, &plan)?;
    if !plan.derived.as_ref().is_some_and(|d| d.work_left()) {
        return Ok(false);
    }
    // the conversion (or the recheck of an older-rule pack) may not write more than the user approved, whatever its steps estimated
    plan.write_cap = Some(write_cap);
    a.prepare(&plan, sink)?;
    Ok(true)
}

fn end_cancelled(app: &Arc<App>, h: &AppHandle, root: &Path, task: &str, step: &str, ctl: &TaskCtl) {
    if ctl.guard_hit.load(Ordering::SeqCst) {
        let w = ctl.written.load(Ordering::SeqCst);
        let c = Coded::new(Code::GuardStopped).with("written", w).with("ledger", guard::ledger_label(root));
        app.log(h, "warn", "prepare", c.english());
        ev_err(h, task, step, &UiErr::new(c, &[errors::OPEN_LOGS]));
    } else {
        app.log(h, "warn", "prepare", "Cancelled; the unfinished step was cleaned up");
        ev(h, task, step, "cancelled", json!({ "message": m(Code::PrepCancelledCleaned) }));
    }
}

/// The plan for installing only the engine (the "install engine" button). Blocking.
pub fn install_plan_blocking(app: &App, root: &Path, id: EngineId, facts: &HardwareFacts, free: Option<u64>) -> Result<Value, UiErr> {
    engine_plan(app, root, id, facts, free, true, None)
}

/// Downloading a native pack without starting it must not require an installable engine or a
/// resolvable selected build: an unresolved selection is carried as a start-only refusal instead.
pub(super) fn native_install_estimate_blocking(app: &App, root: &Path, id: EngineId, facts: &HardwareFacts, free: Option<u64>, selected: Option<&plinth_engines::BuildRef>) -> Result<Value, UiErr> {
    match engine_plan(app, root, id, facts, free, false, selected) {
        Ok(estimate) => Ok(estimate),
        Err(refusal) if refusal.coded.code == Code::NoBuild => native_estimate_without_selection(root, id, facts, free, refusal),
        Err(refusal) => Err(refusal),
    }
}

fn engine_plan(app: &App, root: &Path, id: EngineId, facts: &HardwareFacts, free: Option<u64>, standalone: bool, selected: Option<&plinth_engines::BuildRef>) -> Result<Value, UiErr> {
    let a = make(app, root, id)?;
    engine_plan_with(app, root, id, facts, free, standalone, selected, a)
}

fn engine_plan_with(app: &App, root: &Path, id: EngineId, facts: &HardwareFacts, free: Option<u64>, standalone: bool, selected: Option<&plinth_engines::BuildRef>, a: Arc<dyn EngineAdapter>) -> Result<Value, UiErr> {
    let lib = EngLibrary::new(root);
    let ModelBuildSelection { chosen, strata_unpinned } = selected_installed_state(&lib, id, selected)?;
    let installed: Vec<InstalledBuild> = if strata_unpinned {
        installed_for(a.as_ref(), facts)
    } else {
        match &chosen {
            Some(b) => vec![b.clone()],
            None => installed_for(a.as_ref(), facts),
        }
    };
    let found = if installed.is_empty() { existing_builds(a.as_ref(), root, facts) } else { vec![] };
    let needs_download = installed.is_empty() && found.is_empty();
    if id == EngineId::Ninfer && standalone {
        return Err(ui(Code::QengNinferMissing, &[("engine", json!(label(id)))], &[errors::GO_ENGINES]));
    }
    if id == EngineId::Kvmem && standalone {
        return Err(ui(Code::QengKvmemMissing, &[("engine", json!(label(id)))], &[errors::GO_ENGINES]));
    }
    // A found build with nothing missing is imported by execution without any download. Keep the same
    // zero-download link-only plan and do not consult the feed; only resolve verified packages when no
    // build is found or the found build is incomplete and importing it must fall back to them.
    let link_only = found.first().is_some_and(|f| f.missing.is_empty());
    if id == EngineId::Strata && standalone && installed.is_empty() && !link_only {
        let build = install::download_build(a.as_ref(), facts).map_err(|e| errors::from_engines(&e))?;
        let updater = super::engupd::make_updater(app, root)?;
        let offer = updater.trusted_strata_pair_offer(build.backend, false).map_err(|e| errors::from_engines(&e))?;
        let pp = plinth_engines::strata::package_host::plan_verified_strata_pair(&updater, &offer)
            .map_err(|e| errors::from_engines(&plinth_engines::Error::Unsupported(e.to_string())))?;
        let dl = pp.download_bytes;
        let ip = install::plan_install_for(&EngLibrary::new(root), id, facts).map_err(|e| errors::from_engines(&e))?;
        let big = Big { download_bytes: dl, write_bytes: 0, target: root.to_path_buf(), ledger_root: root.to_path_buf(), free_bytes: free };
        return Ok(json!({
            "engine": id.as_str(), "engine_name": label(id), "installed": false,
            "link_existing": found.first().map(|f| f.root.to_string_lossy().into_owned()),
            "download_bytes": dl, "confirm": big.json(), "note": ip.note,
            "parts": [
                { "name": "control", "label": "Strata Control", "bytes": offer.control_target.size, "present": pp.control_present },
                { "name": "engine", "label": format!("{} engine, {} package ({})", label(id), build.backend.label(), offer.engine.source.name), "bytes": offer.engine_target.size, "present": pp.engine_present },
            ],
        }));
    }
    if standalone && needs_download {
        install::download_build(a.as_ref(), facts).map_err(|e| errors::from_engines(&e))?;
    }
    let ip = install_plan_for(&lib, id, facts).map_err(|e| errors::from_engines(&e))?;
    let dl = if needs_download { ip.download_bytes() } else { 0 };
    let big = Big { download_bytes: dl, write_bytes: 0, target: root.to_path_buf(), ledger_root: root.to_path_buf(), free_bytes: free };
    // A default Strata plan has no model yet to choose a ready conversion for; leave the build
    // unpinned so the later model-aware plan can pick the build that owns the converted files.
    let selected_build = if strata_unpinned { None } else { installed.first().map(selected_build_entry_json) };
    let launch_ready = !installed.is_empty();
    let preparable = launch_ready || !found.is_empty() || !matches!(id, EngineId::Ninfer | EngineId::Kvmem);
    Ok(json!({
        "engine": id.as_str(), "engine_name": label(id), "installed": launch_ready,
        "engine_missing": !launch_ready,
        // Download availability is separate from launch readiness: NInfer is imported by hand.
        "download_available": !matches!(id, EngineId::Ninfer | EngineId::Kvmem),
        "launch_ready": launch_ready, "preparable": preparable,
        "selected_build": selected_build,
        "link_existing": found.first().map(|f| f.root.to_string_lossy().into_owned()),
        "download_bytes": dl, "confirm": big.json(), "note": ip.note,
        "parts": ip.items.iter().map(|i| json!({ "name": i.name, "label": i.label, "bytes": i.assets.iter().map(|x| x.size).sum::<u64>(), "present": i.present })).collect::<Vec<_>>(),
    }))
}

/// A native pack can still be downloaded when an explicit build or active pointer no longer
/// resolves. Keep the estimate download-capable, do not substitute another installed build, and
/// carry the refusal for Prepare+Start only (`finish_native_plan` puts it in `start_problems`).
fn native_estimate_without_selection(root: &Path, id: EngineId, facts: &HardwareFacts, free: Option<u64>, refusal: UiErr) -> Result<Value, UiErr> {
    let lib = EngLibrary::new(root);
    let ip = install_plan_for(&lib, id, facts).map_err(|e| errors::from_engines(&e))?;
    let dl = ip.download_bytes();
    let big = Big { download_bytes: dl, write_bytes: 0, target: root.to_path_buf(), ledger_root: root.to_path_buf(), free_bytes: free };
    let parts: Vec<Value> = ip.items.iter().map(|i| json!({ "name": i.name, "label": i.label, "bytes": i.assets.iter().map(|x| x.size).sum::<u64>(), "present": i.present })).collect();
    Ok(json!({
        "engine": id.as_str(), "engine_name": label(id),
        "installed": false, "engine_missing": true,
        "download_available": !matches!(id, EngineId::Ninfer | EngineId::Kvmem),
        "launch_ready": false, "preparable": false,
        "selected_build": null,
        "link_existing": null,
        "download_bytes": dl,
        "confirm": big.json(),
        "note": ip.note,
        "parts": parts,
        "selection_problem": refusal.coded.to_json(),
    }))
}

/// An event of an engine install: same shape as the llama.cpp install's, `kind: "engine"`.
fn eev(h: &AppHandle, task: &str, state: &str, extra: Value) {
    use tauri::Emitter;
    let mut p = json!({ "task_id": task, "kind": "engine", "step": "download", "state": state, "ts_ms": super::state::now_ms() });
    if let (Some(o), Some(e)) = (p.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            o.insert(k.clone(), v.clone());
        }
    }
    let _ = h.emit("task://progress", p);
}

fn eev_err(h: &AppHandle, task: &str, u: &UiErr) {
    eev(h, task, "error", json!({ "error": u.json(), "message": u.coded.to_json() }));
}

/// The engine install task behind the `engine_install` command for the three Qwen4 engines.
pub async fn install_run(app: Arc<App>, h: AppHandle, task: String, root: PathBuf, id: EngineId, facts: HardwareFacts, approved_bytes: u64, ctl: Arc<TaskCtl>) {
    let name = label(id);
    let _watch = spawn_watchdog(root.clone(), ctl.clone()).await;
    eev(&h, &task, "running", json!({ "message": mp(Code::QengChecking, &[("name", json!(name))]), "pct": 0.0 }));
    let res = {
        let (a2, h2, r2, t2, c2) = (app.clone(), h.clone(), root.clone(), task.clone(), ctl.clone());
        tokio::task::spawn_blocking(move || {
            let (h3, t3) = (h2.clone(), t2.clone());
            let sink = Sink {
                ctl: c2,
                f: move |e: &ProgressEvent| {
                    eev(&h3, &t3, "running", json!({ "message": mp(Code::QengInstalling, &[("name", json!(name)), ("detail", json!(e.message.clone().unwrap_or_else(|| e.task.clone())))]), "file": e.task, "bytes_done": e.done_bytes, "bytes_total": e.total_bytes, "pct": pct_of(e) }));
                },
            };
if id == EngineId::Strata {
                ensure_verified_strata_installed(&a2, &h2, &r2, &facts, approved_bytes, None, &sink)
            } else {
                ensure_installed(&a2, &h2, &r2, id, &facts, approved_bytes, None, &sink)
            }
        })
        .await
    };
    match res {
        Ok(Ok(b)) => {
            app.log(&h, "info", "engines", format!("{name} {} installed", b.build.version));
            super::notify::send(&app, &h, "engine", "engine_installed", &[("name", json!(name))]);
            eev(&h, &task, "done", json!({ "pct": 1.0, "message": m(Code::ProgressInstallDone), "finished": true }));
        }
        Ok(Err(plinth_engines::Error::Cancelled)) => {
            if ctl.guard_hit.load(Ordering::SeqCst) {
                let c = Coded::new(Code::GuardStopped).with("written", ctl.written.load(Ordering::SeqCst)).with("ledger", guard::ledger_label(&root));
                app.log(&h, "warn", "engines", c.english());
                eev_err(&h, &task, &UiErr::new(c, &[errors::OPEN_LOGS]));
            } else {
                app.log(&h, "warn", "engines", format!("Installing {name} was cancelled"));
                eev(&h, &task, "cancelled", json!({ "message": m(Code::ProgressInstallCancelled) }));
            }
        }
        Ok(Err(e)) => {
            app.log(&h, "error", "engines", format!("Installing {name} failed: {e}"));
            eev_err(&h, &task, &errors::from_engines(&e));
        }
        Err(e) => eev_err(&h, &task, &ui(Code::InternalError, &[("detail", json!(e.to_string()))], &[])),
    }
}
/// Before a start: the converted files must already be there. A start never begins a conversion by itself.
/// `Ok` holds the model-scope warnings to show at the start; the engine decides whether it can run the model.
pub fn ready_or_explain(app: &App, root: &Path, id: EngineId, model_path: &Path, facts: &HardwareFacts) -> Result<Vec<String>, UiErr> {
    ready_or_explain_for_profile(app, root, id, model_path, facts, None)
}

/// [`ready_or_explain`] for a start with the actual selected profile (`None` for a plain launch), so readiness
/// resolves the same PLE choice the start will use and an explicit named profile bypasses broken plain settings.
pub fn ready_or_explain_for_profile(app: &App, root: &Path, id: EngineId, model_path: &Path, facts: &HardwareFacts, profile: Option<&str>) -> Result<Vec<String>, UiErr> {
    ready_or_explain_for_model(app, root, id, model_path, None, facts, profile)
}

/// Readiness for a start whose logical library row id is already resolved, so the selected row's PLE table is
/// resolved even when the physical first shard is a verified source alias that no sidecar row names directly.
pub fn ready_or_explain_for_model(app: &App, root: &Path, id: EngineId, model_path: &Path, model_id: Option<&str>, facts: &HardwareFacts, profile: Option<&str>) -> Result<Vec<String>, UiErr> {
    ready_or_explain_for_model_with_build(app, root, id, model_path, model_id, None, facts, profile)
}

pub fn ready_or_explain_for_model_with_build(app: &App, root: &Path, id: EngineId, model_path: &Path, model_id: Option<&str>, build: Option<&plinth_engines::BuildRef>, facts: &HardwareFacts, profile: Option<&str>) -> Result<Vec<String>, UiErr> {
    let a = make(app, root, id)?;
    let lib = EngLibrary::new(root);
let ModelBuildSelection { chosen, strata_unpinned: strata_default } = selected_installed_state(&lib, id, build)?;
    let mut ple_opts = ple_options_for_profile_with_model(&lib, root, model_path, model_id, a.side_inputs(), profile)?;
    ple_opts.build = if strata_default { None } else { chosen.as_ref().map(|b| b.build.clone()) };
    let model = model_files_for_launch(model_path, id, ple_opts.ple_gguf.as_deref())?;
    if chosen.is_none() {
        if id == EngineId::Ninfer {
            return Err(ui(Code::QengNinferMissing, &[("engine", json!(label(id)))], &[errors::GO_ENGINES]));
        }
        if id == EngineId::Kvmem {
            return Err(ui(Code::QengKvmemMissing, &[("engine", json!(label(id)))], &[errors::GO_ENGINES]));
        }
        return Err(ui(Code::QengNotInstalled, &[("engine", json!(label(id)))], &[errors::GO_PREPARE]));
    }
    super::launch_check::specialist(a.as_ref(), facts)?;
    ple_opts.mmproj = basalt_vision_choice(&lib, id, &model, model_id)?;
    let plan = a.plan_for_hardware(&model, &ple_opts, facts).map_err(|e| errors::from_engines(&e))?;
    if let Some(d) = &plan.derived {
        if d.state != "ready" {
            return Err(ui(
                Code::QengNeedsConvert,
                &[("engine", json!(label(id))), ("size", json!(d.needs_bytes)), ("drive", json!(root.to_string_lossy().chars().next().unwrap_or('D').to_ascii_uppercase().to_string())), ("free", json!(d.free_bytes))],
                &[errors::GO_PREPARE],
            ));
        }
    }
    Ok(plan.warnings)
}

#[cfg(test)]
pub(crate) mod budget_env {
    use std::ffi::OsString;
    use std::sync::{Mutex, MutexGuard};

    /// `PLINTH_MAX_NEW_BYTES` is process-wide, and the tests of this binary run in parallel: every test that reads or sets it
    /// holds this lock, and its [`BudgetEnv`] puts back the value it found when the test ends (or panics).
    static BUDGET_ENV: Mutex<()> = Mutex::new(());

    /// The budget variable for one test. A test that plans or starts a download takes it, because a limit in the environment
    /// changes what a plan is refused for and what its `confirm` block says — and a parent that starts the tests may have one
    /// set (`fulltest.ps1` does). The lock is held for the whole test and the old value comes back on drop.
    pub(crate) struct BudgetEnv {
        saved: Option<OsString>,
        _lock: MutexGuard<'static, ()>,
    }

    impl BudgetEnv {
        /// The variable unset: what a person without `PLINTH_MAX_NEW_BYTES` gets.
        pub(crate) fn unset() -> BudgetEnv {
            let lock = BUDGET_ENV.lock().unwrap_or_else(|e| e.into_inner());
            let saved = std::env::var_os("PLINTH_MAX_NEW_BYTES");
            // SAFETY: the lock is held, so no other test of this binary touches the variable, and the value is put back on drop.
            unsafe { std::env::remove_var("PLINTH_MAX_NEW_BYTES") };
            BudgetEnv { saved, _lock: lock }
        }

        /// The variable set to `value` for this test.
        pub(super) fn set(value: &str) -> BudgetEnv {
            let guard = BudgetEnv::unset();
            // SAFETY: as in `unset`: the lock is held and the value is put back on drop.
            unsafe { std::env::set_var("PLINTH_MAX_NEW_BYTES", value) };
            guard
        }
    }

    impl Drop for BudgetEnv {
        fn drop(&mut self) {
            // SAFETY: the lock field is still held here (fields drop after this body), and the old value is put back.
            unsafe {
                match self.saved.take() {
                    Some(v) => std::env::set_var("PLINTH_MAX_NEW_BYTES", v),
                    None => std::env::remove_var("PLINTH_MAX_NEW_BYTES"),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::budget_env::BudgetEnv;
    use super::*;

    #[test]
    fn package_selection_reports_hardware_without_a_model_307() {
        use plinth_engines::{GpuFacts, GpuVendor};
        let d = tempfile::tempdir().unwrap();
        let app = App::for_test(d.path());
        let mut hw = HardwareFacts {
            gpus: vec![GpuFacts {
                name: "AMD Radeon(TM) Graphics".into(), vendor: GpuVendor::Amd, vram_total_mib: 8192,
                vram_free_mib: None, compute_capability: None, driver_version: None,
                uuid: None,
            }],
            ..Default::default()
        };
        let id = EngineId::Strata;
        let a = make(&app, d.path(), id).unwrap();
        let row = info(&app, d.path(), &hw, id);
        assert_eq!(row["install_parts"], json!([]), "the control bundle alone isn't an engine");
        let refusal = errors::from_engines(&install::download_build(a.as_ref(), &hw).unwrap_err());
        let preflight = install_plan_blocking(&app, d.path(), id, &hw, Some(0)).unwrap_err();
        assert_eq!(preflight.json(), refusal.json(), "even before disk checks, never offer only the control bundle");
        assert!(native_install_estimate_blocking(&app, d.path(), id, &hw, None, None).is_ok(), "download-only native packs don't require an engine");
        let missing = plinth_engines::BuildRef { engine: id, version: "missing".into(), backend: plinth_engines::Backend::Cuda13 };
        let unresolved = native_install_estimate_blocking(&app, d.path(), id, &hw, None, Some(&missing))
            .unwrap_or_else(|e| panic!("download-only native packs don't require the selected build: {}", e.plain()));
        assert_eq!(unresolved["installed"], json!(false), "{unresolved}");
        assert_eq!(unresolved["engine_missing"], json!(true), "{unresolved}");
        assert_eq!(unresolved["launch_ready"], json!(false), "{unresolved}");
        assert_eq!(unresolved["preparable"], json!(false), "{unresolved}");
        assert!(unresolved["selected_build"].is_null(), "never replaced by another installed build: {unresolved}");
        assert_eq!(unresolved["selection_problem"]["code"], json!("no_build"), "{unresolved}");
        assert_eq!(unresolved["selection_problem"]["params"]["engine"], json!("Strata"), "{unresolved}");
        assert_eq!(refusal.coded.params["engine"], "Strata");
        assert!(!refusal.english().contains("Qwen4"));
        assert_eq!(refusal.next, [errors::OPEN_LOGS]);
        if cfg!(windows) {
            assert_eq!(refusal.coded.code, Code::EnginePackageUnknownRadeon);
            assert_eq!(refusal.coded.params["gpu"], hw.gpus[0].name);
            hw.gpus[0].name = "AMD Radeon RX 7900 XTX".into();
            assert_eq!(install::download_build(a.as_ref(), &hw).unwrap().backend, plinth_engines::Backend::HipRdna3);
            let plan = install_plan_blocking(&app, d.path(), id, &hw, None).unwrap();
            assert!(plan["parts"].as_array().unwrap().iter().any(|p| p["name"] == "engine"));
        }
        hw.gpus[0].vendor = GpuVendor::Nvidia;
        hw.gpus[0].name = "NVIDIA RTX 4070".into();
        hw.gpus[0].compute_capability = Some((8, 9));
        hw.gpus[0].driver_version = Some("550.00".into());
        let old = errors::from_engines(&install::download_build(a.as_ref(), &hw).unwrap_err());
        assert_eq!(install_plan_blocking(&app, d.path(), id, &hw, None).unwrap_err().json(), old.json());
        assert_eq!(old.coded.code, Code::EnginePackageUnavailable);
        assert!(old.english().contains("550.00") && !old.english().contains("Qwen4"));
        assert!(old.english().contains("576.02") && !old.english().contains("580.00"));
        hw.gpus[0].driver_version = Some("576.02".into());
        assert_eq!(install::download_build(a.as_ref(), &hw).unwrap().backend, plinth_engines::Backend::Cuda12);
        assert_eq!(errors::default_next(Code::Unsupported), [errors::CHOOSE_OTHER_MODEL]);
    }

    fn kvmem_test_package(root: &Path, variant: plinth_engines::kvmem::identity::Variant) -> PathBuf {
        use plinth_engines::kvmem::identity::{PACKAGE_VERSION, REQUIRED_FILES, UPSTREAM};
        let root = root.join(format!("pkg-{}", variant.target()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("VERSION"), format!("{PACKAGE_VERSION}
")).unwrap();
        let build = json!({
            "backend": "polystrata",
            "gpu_backend": variant.launcher_backend(),
            "target": variant.target(),
            "offline_python_included": true,
            "source": { "upstream": UPSTREAM },
            "capability_scope": { "gpu_count": 1 },
        });
        std::fs::write(root.join("BUILD-INFO.json"), serde_json::to_vec_pretty(&build).unwrap()).unwrap();
        let mut sums = String::new();
        for name in REQUIRED_FILES {
            if *name == "SHA256SUMS" {
                continue;
            }
            let path = root.join(name);
            if !path.is_file() {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                let bytes = format!("INERT SYNTHETIC FIXTURE
{name}
").into_bytes();
                std::fs::write(&path, &bytes).unwrap();
            }
            let bytes = std::fs::read(&path).unwrap();
            sums.push_str(&format!("{}  {}
", plinth_core::hash::sha256_bytes(&bytes), name));
        }
        std::fs::write(root.join("SHA256SUMS"), sums).unwrap();
        root
    }

    #[test]
    fn kvmem_plan_and_auto_import_only_consider_packages_matching_the_gpu_vendor() {
        use plinth_engines::kvmem::identity::Variant;
        let t = tempfile::tempdir().unwrap();
        let app_dir = t.path().join("app");
        let lib = app_dir.join("library");
        let scan = t.path().join("scan");
        std::fs::create_dir_all(&lib).unwrap();
        let hip = kvmem_test_package(&scan, Variant::AmdRx7000);
        let cuda = kvmem_test_package(&scan, Variant::NvidiaRtx50);
        assert!(hip < cuda, "the HIP folder sorts first, reproducing the review's failure order");
        let app = App::for_test(&app_dir);
        let mut hw = HardwareFacts {
            gpus: vec![plinth_engines::GpuFacts {
                name: "Synthetic RTX".into(),
                vendor: plinth_engines::GpuVendor::Nvidia,
                vram_total_mib: 16_000,
                vram_free_mib: Some(16_000),
                compute_capability: Some((12, 0)),
                driver_version: Some("621.47".into()),
                uuid: Some("GPU-00000000-0000-0000-0000-000000000001".into()),
            }],
            ..Default::default()
        };
        let adapter: Arc<dyn EngineAdapter> =
            Arc::new(KvmemAdapter::new(EngLibrary::new(&lib)).with_scan_dir(&scan, "test"));
        let found = existing_builds(adapter.as_ref(), &lib, &hw);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].root, cuda);
        let preview = engine_plan_with(&app, &lib, EngineId::Kvmem, &hw, None, false, None, adapter.clone())
            .unwrap_or_else(|e| panic!("{}", e.plain()));
        assert_eq!(Path::new(preview["link_existing"].as_str().unwrap()), cuda.as_path(), "{preview}");
        assert_eq!(preview["download_available"], json!(false), "{preview}");
        let imported = adapter.import(&found[0], &plinth_engines::NoProgress).unwrap();
        assert_eq!(imported.build.backend, plinth_engines::Backend::Cuda13);
        assert!(
            !lib.join("engines/kvmem").join("0.20.poly2-hip_rdna3").exists(),
            "the incompatible vendor package was not registered"
        );

        // An AMD-only PC keeps the HIP package and ignores the CUDA one.
        hw.gpus[0].vendor = plinth_engines::GpuVendor::Amd;
        hw.gpus[0].name = "Synthetic RX".into();
        hw.gpus[0].compute_capability = None;
        hw.gpus[0].uuid = None;
        let lib_amd = t.path().join("lib-amd");
        std::fs::create_dir_all(&lib_amd).unwrap();
        let adapter_amd: Arc<dyn EngineAdapter> =
            Arc::new(KvmemAdapter::new(EngLibrary::new(&lib_amd)).with_scan_dir(&scan, "test"));
        let found_amd = existing_builds(adapter_amd.as_ref(), &lib_amd, &hw);
        assert_eq!(found_amd.len(), 1, "{found_amd:?}");
        assert_eq!(found_amd[0].root, hip);
        let preview_amd = engine_plan_with(&app, &lib_amd, EngineId::Kvmem, &hw, None, false, None, adapter_amd)
            .unwrap_or_else(|e| panic!("{}", e.plain()));
        assert_eq!(Path::new(preview_amd["link_existing"].as_str().unwrap()), hip.as_path(), "{preview_amd}");
    }

    fn external_strata_folder(scan: &Path) -> PathBuf {
        let dir = scan.join("strata-engine-0.1.56");
        std::fs::create_dir_all(&dir).unwrap();
        let files: [(&str, &[u8]); 4] = [
            ("strata.exe", b"external strata fixture"),
            ("strata-vision.exe", b"vision"),
            ("strata_kq.dll", b"kq"),
            ("BUILD.json", br#"{"version":"0.1.56","commit":"fixture","archs":[60,75,89],"cuda":"12.9","vision":"gpu-cuda12"}"#),
        ];
        for &(name, bytes) in &files {
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        let entries: Vec<String> = files
            .iter()
            .map(|&(name, bytes)| format!(r#"{{"path":"{name}","sha256":"{}","bytes":{}}}"#, plinth_core::hash::sha256_bytes(bytes), bytes.len()))
            .collect();
        let manifest = format!(
            r#"{{"schema_version":2,"id":"strata-engine","name":"strata-engine","version":"0.1.56","platform":"windows-x86_64","backend":"cuda","archs":["sm_60","sm_75","sm_89"],"entrypoint":"strata.exe","variant":"cuda12","files":[{}],"signature":{{"alg":"ed25519","key_id":"fixture","value":"AAAA"}}}}"#,
            entries.join(",")
        );
        std::fs::write(dir.join("engine-component.json"), manifest).unwrap();
        let ctl = scan.join("terminal");
        std::fs::create_dir_all(ctl.join("serve")).unwrap();
        std::fs::create_dir_all(ctl.join("tools")).unwrap();
        std::fs::write(ctl.join("serve/server.py"), b"# fixture").unwrap();
        std::fs::write(ctl.join("tools/strata_tokenizer.py"), b"# fixture").unwrap();
        let python = plinth_engines::install::control_python(&ctl);
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(&python, b"python").unwrap();
        std::fs::write(ctl.join("BUNDLE.json"), br#"{"schema_version":1,"component":"strata-control","version":"0.1.77"}"#).unwrap();
        dir
    }

    #[test]
    fn a_complete_external_strata_is_linked_without_feed_or_download() {
        let t = tempfile::tempdir().unwrap();
        let app_dir = t.path().join("app");
        let lib = app_dir.join("library");
        std::fs::create_dir_all(&lib).unwrap();
        let scan = t.path().join("scan");
        let folder = external_strata_folder(&scan);
        let adapter: Arc<dyn EngineAdapter> = Arc::new(StrataAdapter::new(EngLibrary::new(&lib)).with_scan_dir(&scan, "a folder you added"));
        let app = App::for_test(&app_dir);
        app.settings.lock().unwrap().proxy = Some("http://127.0.0.1:1".into());
        let facts = HardwareFacts::default();
        let plan = engine_plan_with(&app, &lib, EngineId::Strata, &facts, None, true, None, adapter.clone()).unwrap_or_else(|e| panic!("{}", e.plain()));
        assert_eq!(plan["download_bytes"], json!(0), "{plan}");
        assert_eq!(plan["link_existing"], json!(folder.to_string_lossy().into_owned()), "{plan}");
        let found = existing_builds(adapter.as_ref(), &lib, &facts);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].missing.is_empty(), "{:?}", found[0].missing);
        let imported = adapter.import(&found[0], &plinth_engines::NoProgress).unwrap();
        assert_eq!(imported.build.version, "0.1.56");
        assert_eq!(imported.root, lib.join("engines/strata/0.1.56-cuda12"));
        assert!(!lib.join("engines/strata").read_dir().unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with(".strata-pair-")));
    }

    #[test]
fn an_installed_build_needs_no_downloadable_package_307() {
        let s = source();
        let app = App::for_test(&s.app_dir);
        let hw = HardwareFacts::default();
        let id = EngineId::Basalt;
        assert!(make(&app, &s.lib, id).unwrap().recommend_build(&hw).is_none());
        let plan = install_plan_blocking(&app, &s.lib, id, &hw, None).unwrap();
        assert_eq!(plan["installed"], true);
        assert_eq!(plan["download_bytes"], 0);
    }

    fn ninfer_test_build(root: &Path, version: &str, backend: plinth_engines::Backend) -> String {
        let name = format!("{version}-{}", backend.as_str());
        let dir = root.join("engines").join("ninfer").join(&name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ninfer-serve.exe"), format!("fixture {version} {backend:?}")).unwrap();
        let meta = plinth_engines::engine_build::BuildMeta {
            build: plinth_engines::BuildRef { engine: EngineId::Ninfer, version: version.into(), backend },
            commit: None,
            server_exe_rel: PathBuf::from("ninfer-serve.exe"),
            linked_components: vec![], external_components: vec![], library_components: vec![],
            imported_from: root.join("scan").join(&name),
        };
        plinth_engines::engine_build::write_engine_json(&dir, &meta, plinth_engines::InstallMode::Referenced, false).unwrap();
        name
    }

    static NINFER_SCAN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn write_ninfer_model(path: &Path) {
        let directory = json!({
            "components": {"text": {"config": {"model_type": "qwen3_5", "max_position_embeddings": 32768}}},
            "objects": [{"id": "weights", "kind": "resource", "encoding": "raw", "offset": 0, "bytes": 32}],
            "bindings": {}, "uses": [], "files": [{"path": null, "payload_bytes": 32}],
            "metadata": {"name": "Discoverable NInfer model"}
        });
        let json = serde_json::to_vec(&directory).unwrap();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"NINFER\0\x03");
        bytes.extend_from_slice(&(json.len() as u64).to_le_bytes());
        bytes.extend_from_slice(&[3u8; 16]);
        bytes.extend_from_slice(&json);
        bytes.resize(bytes.len().div_ceil(4096) * 4096, 0);
        bytes.resize(bytes.len() + 32, 7);
        std::fs::write(path, bytes).unwrap();
    }

    struct ScanEnv(Option<std::ffi::OsString>);

    impl Drop for ScanEnv {
        fn drop(&mut self) {
            // SAFETY: every test that reads or sets PLINTH_ENGINE_SCAN or builds a NInfer adapter holds NINFER_SCAN_LOCK.
            unsafe {
                match &self.0 {
                    Some(v) => std::env::set_var("PLINTH_ENGINE_SCAN", v),
                    None => std::env::remove_var("PLINTH_ENGINE_SCAN"),
                }
            }
        }
    }

    #[test]
    fn ninfer_native_engine_plan_reports_a_missing_build_and_keeps_the_selected_one() {
        let _scan = NINFER_SCAN_LOCK.lock().unwrap();
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let app = App::for_test(&root);
        let hw = HardwareFacts {
            gpus: vec![plinth_engines::GpuFacts {
                name: "RTX 5070 Ti fixture".into(), vendor: plinth_engines::GpuVendor::Nvidia,
                vram_total_mib: 16 * 1024, vram_free_mib: None, compute_capability: Some((12, 0)),
                driver_version: Some("621.47".into()),
                uuid: None,
            }],
            ram_total_bytes: 32 << 30, ram_free_bytes: None,
        };
        let empty = native_install_estimate_blocking(&app, &root, EngineId::Ninfer, &hw, None, None).unwrap();
        assert_eq!(empty["installed"], json!(false), "{empty}");
        assert_eq!(empty["engine_missing"], json!(true), "{empty}");
        assert_eq!(empty["launch_ready"], json!(false), "{empty}");
        assert_eq!(empty["preparable"], json!(false), "there is no installer route for NInfer: {empty}");
        assert_eq!(empty["download_available"], json!(false), "{empty}");
        assert_eq!(empty["download_bytes"], json!(0), "{empty}");
        assert!(empty["selected_build"].is_null(), "{empty}");

        let backend = plinth_engines::Backend::Cuda13;
        let older = ninfer_test_build(&root, "2025.1", backend);
        ninfer_test_build(&root, "2025.2", backend);
        let lib = EngLibrary::new(&root);
        plinth_engines::active::write(&lib, EngineId::Ninfer, &older, None, "test selection").unwrap();
        let selected = native_install_estimate_blocking(&app, &root, EngineId::Ninfer, &hw, None, None).unwrap();
        assert_eq!(selected["installed"], json!(true), "{selected}");
        assert_eq!(selected["launch_ready"], json!(true), "{selected}");
        assert_eq!(selected["preparable"], json!(true), "{selected}");
        assert_eq!(selected["selected_build"]["version"], json!("2025.1"),
            "the active older build is the first installed build and stays selected through preparation: {selected}");
        let explicit = plinth_engines::BuildRef { engine: EngineId::Ninfer, version: "2025.2".into(), backend };
        let picked = native_install_estimate_blocking(&app, &root, EngineId::Ninfer, &hw, None, Some(&explicit)).unwrap();
        assert_eq!(picked["selected_build"]["version"], json!("2025.2"), "an explicit non-active build is kept through preparation: {picked}");
        assert_eq!(plinth_engines::active::read(&lib, EngineId::Ninfer).unwrap().active, older, "an explicit selection does not rewrite active.json");
        let row = info(&app, &root, &hw, EngineId::Ninfer);
        let listed: Vec<&str> = row["builds"].as_array().unwrap().iter().map(|b| b["version"].as_str().unwrap()).collect();
        assert_eq!(listed, vec!["2025.1", "2025.2"], "the Prepare build list uses the installed builds with active first: {row}");
        let missing = plinth_engines::BuildRef { engine: EngineId::Ninfer, version: "missing".into(), backend };
        let missing_plan = native_install_estimate_blocking(&app, &root, EngineId::Ninfer, &hw, None, Some(&missing))
            .unwrap_or_else(|e| panic!("a missing explicit build must stay downloadable for Download Only: {}", e.plain()));
        assert_eq!(missing_plan["installed"], json!(false), "{missing_plan}");
        assert_eq!(missing_plan["launch_ready"], json!(false), "{missing_plan}");
        assert_eq!(missing_plan["preparable"], json!(false), "{missing_plan}");
        assert_eq!(missing_plan["download_available"], json!(false), "{missing_plan}");
        assert_eq!(missing_plan["download_bytes"], json!(0), "{missing_plan}");
        assert!(missing_plan["selected_build"].is_null(), "never replaced by the active/first build: {missing_plan}");
        assert_eq!(missing_plan["selection_problem"]["code"], json!("no_build"), "{missing_plan}");
        assert_eq!(missing_plan["selection_problem"]["params"]["engine"], json!("NInfer"), "{missing_plan}");
        assert_eq!(plinth_engines::active::read(&lib, EngineId::Ninfer).unwrap().active, older, "a missing explicit selection does not rewrite active.json");
        plinth_engines::active::write(&lib, EngineId::Ninfer, "missing-active", None, "test broken pointer").unwrap();
        let broken = native_install_estimate_blocking(&app, &root, EngineId::Ninfer, &hw, None, None)
            .unwrap_or_else(|e| panic!("a broken active pointer must stay downloadable for Download Only: {}", e.plain()));
        assert_eq!(broken["installed"], json!(false), "{broken}");
        assert_eq!(broken["launch_ready"], json!(false), "{broken}");
        assert_eq!(broken["preparable"], json!(false), "{broken}");
        assert!(broken["selected_build"].is_null(), "a broken active pointer never falls back to the first build: {broken}");
        assert_eq!(broken["selection_problem"]["code"], json!("no_build"), "{broken}");
        assert_eq!(broken["selection_problem"]["params"]["engine"], json!("NInfer"), "{broken}");
        assert_eq!(plinth_engines::active::read(&lib, EngineId::Ninfer).unwrap().active, "missing-active", "a broken pointer is not treated as absent or rewritten");
        plinth_engines::active::write(&lib, EngineId::Ninfer, &older, None, "restore").unwrap();
        let adapter = make(&app, &root, EngineId::Ninfer).unwrap();
        assert_eq!(installed_for(adapter.as_ref(), &hw).first().unwrap().build.version, "2025.1");
    }

    #[test]
    fn a_discoverable_ninfer_build_plans_before_it_is_imported() {
        let _scan = NINFER_SCAN_LOCK.lock().unwrap();
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let scan = t.path().join("scan");
        let models = t.path().join("models");
        std::fs::create_dir_all(&scan).unwrap();
        std::fs::create_dir_all(&models).unwrap();
        std::fs::write(scan.join("ninfer-serve.exe"), b"fixture NInfer build").unwrap();
        let model_path = models.join("demo.ninfer");
        write_ninfer_model(&model_path);
        let _env = {
            let old = std::env::var_os("PLINTH_ENGINE_SCAN");
            // SAFETY: this test and the other NInfer plan test hold NINFER_SCAN_LOCK while the variable is set.
            unsafe { std::env::set_var("PLINTH_ENGINE_SCAN", &scan) };
            ScanEnv(old)
        };
        let app = App::for_test(&root);
        let hw = HardwareFacts {
            gpus: vec![plinth_engines::GpuFacts {
                name: "RTX 5070 Ti fixture".into(), vendor: plinth_engines::GpuVendor::Nvidia,
                vram_total_mib: 16 * 1024, vram_free_mib: None, compute_capability: Some((12, 0)),
                driver_version: Some("621.47".into()),
                uuid: None,
            }],
            ram_total_bytes: 32 << 30, ram_free_bytes: None,
        };
        let estimate = native_install_estimate_blocking(&app, &root, EngineId::Ninfer, &hw, None, None).unwrap();
        assert_eq!(estimate["installed"], json!(false), "{estimate}");
        assert_eq!(estimate["preparable"], json!(true), "the discoverable build can be imported by the run: {estimate}");
        assert_eq!(estimate["download_bytes"], json!(0), "{estimate}");
        assert_eq!(Path::new(estimate["link_existing"].as_str().unwrap()), scan.as_path(), "{estimate}");
        let plan = plan_blocking_for_model_with_build(&app, &root, EngineId::Ninfer, &model_path, None, None, &hw, None, &plinth_engines::NoProgress)
            .unwrap_or_else(|e| panic!("a discoverable build is preparable before import: {}", e.plain()));
        assert_eq!(plan.json["engine_install"]["needed"], json!(true), "{}", plan.json);
        assert_eq!(Path::new(plan.json["engine_install"]["link_existing"].as_str().unwrap()), scan.as_path(), "{}", plan.json);
        assert_eq!(plan.big.download_bytes, 0, "linking a discovered build downloads nothing");
        assert_eq!(plan.big.write_bytes, 0, "NInfer runs the pack in place and writes nothing");
        assert!(!plan.needs_prepare, "no conversion or preparation is needed before linking the build");
        assert!(plan.json["problems"].as_array().unwrap().is_empty(), "{}", plan.json);
        let bare = t.path().join("bare");
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::write(bare.join("unrelated.txt"), b"not an engine").unwrap();
        // SAFETY: still under NINFER_SCAN_LOCK, an empty scan has no NInfer build and keeps the coded refusal.
        unsafe { std::env::set_var("PLINTH_ENGINE_SCAN", &bare) };
        let refusal = match plan_blocking_for_model_with_build(&app, &root, EngineId::Ninfer, &model_path, None, None, &hw, None, &plinth_engines::NoProgress) {
            Ok(_) => panic!("without any installed or discoverable build the plan must refuse"),
            Err(e) => e,
        };
        assert_eq!(refusal.coded.code, Code::QengNinferMissing);
    }

    #[test]
    fn local_plan_selected_build_reads_ninfer_build_from_top_level_or_nested_q4() {
        let build = plinth_engines::BuildRef { engine: EngineId::Ninfer, version: "2025.2".into(), backend: plinth_engines::Backend::Cuda13 };
        let obj = json!({"engine": "ninfer", "version": "2025.2", "backend": "cuda13"});
        assert_eq!(plan_selected_build(&json!({ "selected_build": obj })), Some(build.clone()));
        assert_eq!(plan_selected_build(&json!({ "selected_build": null, "q4": { "selected_build": obj } })), Some(build.clone()));
        assert_eq!(plan_selected_build(&json!({ "selected_build": null, "q4": { "selected_build": null } })), None);
        assert_eq!(plan_selected_build(&json!({})), None, "an unspecified build keeps the active default");
    }

    // ---- a folder that is the source of an installed build is not offered for a second check ----

    /// A library with one hardlinked Basalt build, and the folder it was imported from, as the import writes them.
    struct Source {
        _t: tempfile::TempDir,
        app_dir: PathBuf,
        lib: PathBuf,
        build: PathBuf,
        folder: PathBuf,
        copy: PathBuf,
    }

    fn folder_files() -> Vec<(&'static str, &'static [u8])> {
        vec![("bin/basalt.exe", b"an executable no pin and no install record vouches for"), ("serve/__init__.py", b"serve tree"), ("LICENSE", b"licence")]
    }

    fn write_folder(folder: &Path) {
        for (rel, bytes) in folder_files() {
            let p = folder.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, bytes).unwrap();
        }
    }

    /// The build the import of `folder` leaves: every file hardlinked, the record naming the folder, and the capabilities
    /// record the import writes right after it.
    fn import_into(lib: &Path, folder: &Path) -> PathBuf {
        let dest = lib.join("engines").join("basalt").join("v0.7.4-cuda13");
        std::fs::create_dir_all(&dest).unwrap();
        for (rel, _) in folder_files() {
            let target = dest.join(rel);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::hard_link(folder.join(rel), &target).unwrap();
        }
        let meta = plinth_engines::engine_build::BuildMeta {
            build: plinth_engines::BuildRef { engine: EngineId::Basalt, version: "v0.7.4".into(), backend: plinth_engines::Backend::Cuda13 },
            commit: None,
            server_exe_rel: PathBuf::from("bin/basalt.exe"),
            linked_components: vec![],
            external_components: vec![],
            library_components: vec![],
            imported_from: folder.to_path_buf(),
        };
        plinth_engines::engine_build::write_engine_json(&dest, &meta, plinth_engines::InstallMode::Hardlinked, false).unwrap();
        let build = plinth_engines::engine_build::installed_from(&dest).unwrap();
        let mut notes = Vec::new();
        let now = plinth_engines::caps::record::Now::of(&build, &mut notes).unwrap();
        let rec = plinth_engines::caps::record::Record::new(
            plinth_engines::caps::record::Key {
                exe_sha256: plinth_engines::download::sha256_file(&build.server_exe).unwrap(),
                exe_size: now.exe_size,
                exe_mtime_ns: now.exe_mtime_ns,
                control_digest: None,
            },
            plinth_engines::caps::record::ControlRecord { state: "not_available".into(), python: None, error: None, files: vec![] },
        );
        plinth_engines::caps::record::write(&dest, &rec).unwrap();
        dest
    }

    /// The app's own folder, its library, the folder a build was imported from and another copy of the same release.
    fn source() -> Source {
        let t = tempfile::tempdir().unwrap();
        let app_dir = t.path().join("app");
        let lib = app_dir.join("library");
        let scan = t.path().join("scan");
        let folder = scan.join("basalt-v0.7.4-windows-x64");
        let copy = scan.join("another-copy").join("basalt-v0.7.4-windows-x64");
        std::fs::create_dir_all(&lib).unwrap();
        write_folder(&folder);
        write_folder(&copy);
        let build = import_into(&lib, &folder);
        std::fs::write(app_dir.join("settings.json"), r#"{"schema":1,"gateway_port":17870}"#).unwrap();
        std::fs::write(app_dir.join("desktop-ui.json"), json!({ "engine_scan": [scan.to_string_lossy()] }).to_string()).unwrap();
        Source { _t: t, app_dir, lib, build, folder, copy }
    }

    /// The folders of the Basalt row that are listed as "found, not yet usable".
    fn rejected_roots(s: &Source) -> Vec<String> {
        let app = App::for_test(&s.app_dir);
        let row = info(&app, &s.lib, &HardwareFacts::default(), EngineId::Basalt);
        row["found"].as_array().unwrap().iter().filter(|f| f["usable"] == json!(false)).map(|f| f["root"].as_str().unwrap().to_string()).collect()
    }

    fn same_folder(a: &Path, b: &Path) -> bool {
        let full = |p: &Path| std::fs::canonicalize(p).map(|c| c.to_string_lossy().to_ascii_lowercase()).unwrap_or_else(|_| p.to_string_lossy().to_ascii_lowercase());
        full(a) == full(b)
    }

    #[test]
    fn a_folder_that_is_the_source_of_an_installed_build_is_not_listed_again() {
        let s = source();
        let listed = rejected_roots(&s);
        assert!(listed.iter().all(|r| !same_folder(Path::new(r), &s.folder)), "the folder the build was imported from is not offered again: {listed:?}");
        assert_eq!(listed.len(), 1, "the other copy is still listed: {listed:?}");
        assert!(same_folder(Path::new(&listed[0]), &s.copy), "{listed:?}");
    }

    #[test]
    fn the_same_folder_reached_through_another_spelling_is_not_listed_again() {
        let s = source();
        // the folder is scanned through a spelling that goes through a `..` step: it is the same folder
        let other = s.folder.join("..").join(s.folder.file_name().unwrap());
        std::fs::write(s.app_dir.join("desktop-ui.json"), json!({ "engine_scan": [other.to_string_lossy()] }).to_string()).unwrap();
        let listed = rejected_roots(&s);
        assert!(listed.iter().all(|r| !same_folder(Path::new(r), &s.folder)), "another spelling of the same folder is not a second copy: {listed:?}");
    }

    #[test]
    fn a_folder_that_changed_is_listed_again_with_its_reason() {
        let s = source();
        // the person adds a file to the folder after the import
        std::fs::create_dir_all(s.folder.join("tools")).unwrap();
        std::fs::write(s.folder.join("tools/model_file.py"), b"a file the person added").unwrap();
        let listed = rejected_roots(&s);
        assert!(listed.iter().any(|r| same_folder(Path::new(r), &s.folder)), "a folder that changed is listed again: {listed:?}");
        // and the row keeps its reason
        let app = App::for_test(&s.app_dir);
        let row = info(&app, &s.lib, &HardwareFacts::default(), EngineId::Basalt);
        let entry = row["found"].as_array().unwrap().iter().find(|f| same_folder(Path::new(f["root"].as_str().unwrap()), &s.folder)).unwrap();
        assert!(entry["reason"].as_str().is_some_and(|r| !r.is_empty()), "{entry}");
    }

    #[test]
    fn an_uninstalled_build_brings_the_folder_back() {
        let s = source();
        std::fs::remove_dir_all(&s.build).unwrap();
        let listed = rejected_roots(&s);
        assert!(listed.iter().any(|r| same_folder(Path::new(r), &s.folder)), "with no build installed, the folder is listed again: {listed:?}");
    }

    #[test]
    fn a_refresh_answers_the_same() {
        let s = source();
        let first = rejected_roots(&s);
        let second = rejected_roots(&s);
        assert_eq!(first, second, "the row does not flicker between two listings");
        assert_eq!(first.len(), 1, "{first:?}");
    }

    #[test]
    fn a_build_that_names_no_folder_leaves_the_folder_listed() {
        let s = source();
        // a record that names another folder: the evidence is not about this one
        let meta = plinth_engines::engine_build::BuildMeta {
            build: plinth_engines::BuildRef { engine: EngineId::Basalt, version: "v0.7.4".into(), backend: plinth_engines::Backend::Cuda13 },
            commit: None,
            server_exe_rel: PathBuf::from("bin/basalt.exe"),
            linked_components: vec![],
            external_components: vec![],
            library_components: vec![],
            imported_from: s.copy.clone(),
        };
        plinth_engines::engine_build::write_engine_json(&s.build, &meta, plinth_engines::InstallMode::Hardlinked, false).unwrap();
        let listed = rejected_roots(&s);
        assert!(listed.iter().any(|r| same_folder(Path::new(r), &s.folder)), "a record naming another folder is no evidence for this one: {listed:?}");
    }

    #[test]
    fn basalt_is_listed_and_startable_with_a_default_settings_file() {
        let t = tempfile::tempdir().unwrap();
        // the files the app writes when nothing was changed, plus the key an older build left behind
        std::fs::write(t.path().join("settings.json"), r#"{"schema":1,"gateway_port":17870}"#).unwrap();
        std::fs::write(t.path().join("desktop-ui.json"), r#"{"theme":"system","experimental_basalt":true}"#).unwrap();
        let app = App::for_test(t.path());
        assert!(app.ui.lock().unwrap().get("experimental_basalt").is_none(), "the old switch is ignored");
        let facts = HardwareFacts::default();
        let row = info(&app, t.path(), &facts, EngineId::Basalt);
        assert_eq!((row["id"].as_str(), row["name"].as_str(), row["role"].as_str()), (Some("basalt"), Some("Basalt"), Some("specialist")));
        assert!(row.get("gated").is_none() && row.get("experimental").is_none(), "no gate fields: {row}");
        assert_eq!(row["note"]["code"].as_str(), Some("engine_note_basalt"));
        // the start path builds its adapter without any switch (it stops at no build installed, not at a gate)
        let a = match make(&app, t.path(), EngineId::Basalt) {
            Ok(a) => a,
            Err(e) => panic!("a Basalt adapter without a setting: {}", e.plain()),
        };
        let f = t.path().join("m.gguf");
        std::fs::write(&f, b"GGUF").unwrap();
        let m = ModelFiles { name: "m".into(), shards: vec![f], total_bytes: 4, facts: Default::default(), companions: vec![] };
        let e = a.plan(&m, &LaunchOptions::default()).unwrap_err().to_string();
        assert!(!e.contains("experimental") && !e.to_lowercase().contains("switch"), "{e}");
        let s = a.probe_support(&facts);
        assert!(!s.reasons.join(" ").to_lowercase().contains("experimental"), "{:?}", s.reasons);
        // a model outside the verified set is offered by all three engines, not hidden
        let gpu = plinth_engines::GpuFacts {
            name: "RTX 5070 Ti".into(),
            vendor: plinth_engines::GpuVendor::Nvidia,
            vram_total_mib: 16_303,
            vram_free_mib: None,
            compute_capability: Some((12, 0)),
            driver_version: Some("621.40".into()),
            uuid: None,
        };
        let hw = HardwareFacts { gpus: vec![gpu], ram_total_bytes: 32 << 30, ram_free_bytes: None };
        let other = ModelFiles {
            name: "m".into(),
            shards: vec![t.path().join("m.gguf")],
            total_bytes: 4,
            facts: plinth_engines::gguf::GgufFacts { architecture: Some("llama".into()), ..Default::default() },
            companions: vec![],
        };
        let ids: Vec<&str> = engines_for(&app, t.path(), &other, &hw).iter().map(|(id, _)| id.as_str()).collect();
        // another architecture: the seats stay. llama.cpp leads, because it reads such a GGUF in place and no specialist documents the
        // family, and the three Qwen4 specialists are listed with the reason that they do not (their own probe still warns about it).
        // An engine is no longer hidden because the family is outside the table it was built for.
        assert_eq!(ids, ["llama_cpp", "polystrata", "strata", "basalt"], "every seat stays for an architecture no specialist lists");
        // the reasons the seats carry are the recommendation's own (`EngineChoiceUnlisted`), tested there; here what matters is that
        // no engine disappears from the card
        // a file set of the right architecture that is not the verified one stays listed, with the warning
        let q4 = ModelFiles { facts: plinth_engines::gguf::GgufFacts { architecture: Some(plinth_engines::qwen4::ARCH.into()), ..Default::default() }, ..other.clone() };
        let ids: Vec<&str> = engines_for(&app, t.path(), &q4, &hw).iter().map(|(id, _)| id.as_str()).collect();
        // A plain GGUF of the verified family on an RTX 50: PolyStrata reads the files in place, Strata converts it once, Basalt
        // converts it into its own pack (the slower path it documents), llama.cpp is last.
        assert_eq!(ids, ["polystrata", "strata", "basalt", "llama_cpp"], "a plain GGUF on an RTX 50: PolyStrata first, llama.cpp last");
        let warnings: Vec<String> = engines_for(&app, t.path(), &q4, &hw).iter().flat_map(|(_, s)| s.warnings.clone()).collect();
        assert!(warnings.iter().any(|w| w.contains("Only verified with Qwen4-35B-A3B")), "another quantization warns instead of disappearing: {warnings:?}");
        // Basalt's own native pack is the one model only Basalt reads: for that shape the card's order is Basalt alone, and the support
        // comes from the adapter's own probe (the card class), which is what the card and the prepare screen list. The published pack
        // (34 GB) is not on this PC, so the shape is what is asked about here, not a file.
        let pack_order = |hw: &HardwareFacts| -> Vec<EngineId> {
            let shape = plinth_engines::recommend::ModelShape { basalt_pack: true, ..Default::default() };
            let answer = |id: EngineId| match make(&app, t.path(), id) { Ok(a) => a.probe_support(hw), Err(e) => panic!("an adapter for {}: {}", id.as_str(), e.plain()) };
            plinth_engines::recommend::engine_order(hw, &shape, &answer).into_iter().map(|c| c.engine).collect()
        };
        assert_eq!(pack_order(&hw), [EngineId::Basalt], "a native .basalt pack is Basalt's alone");
        // on a card without the Blackwell kernels there is no reader at all: Basalt's own probe refuses it (the build has no kernels for
        // the card) and llama.cpp cannot read a .basalt file, so the card lists no engine for the pack. The reason the adapter gives is
        // the one the engine row shows wherever Basalt is listed.
        let ada = plinth_engines::GpuFacts { compute_capability: Some((8, 9)), ..hw.gpus[0].clone() };
        let hw_ada = HardwareFacts { gpus: vec![ada], ..hw.clone() };
        let refused = match make(&app, t.path(), EngineId::Basalt) { Ok(a) => a.probe_support(&hw_ada), Err(e) => panic!("a Basalt adapter: {}", e.plain()) };
        assert_eq!(refused.level, SupportLevel::Unsupported, "{:?}", refused.reasons);
        assert!(refused.reasons.iter().any(|r| r.contains("compiled only for RTX 50-series cards")), "{:?}", refused.reasons);
        assert!(pack_order(&hw_ada).is_empty(), "a card the pack cannot run on lists no engine for it");
        // a .basalt file that is not the published pack is offered as an unverified pack instead of being refused (the adapter's own
        // warning names the file, its size and its digest): the plan and the start happen, and Basalt decides at load
        std::fs::write(t.path().join("other.basalt"), b"basalt pack").unwrap();
        let other_pack = ModelFiles { name: "other".into(), shards: vec![t.path().join("other.basalt")], total_bytes: 11, facts: Default::default(), companions: vec![] };
        let basalt = match make(&app, t.path(), EngineId::Basalt) { Ok(a) => a, Err(e) => panic!("a Basalt adapter: {}", e.plain()) };
        let s = basalt.probe_model(&other_pack, &hw);
        assert_ne!(s.level, SupportLevel::Unsupported, "identity does not refuse a pack: {:?}", s.reasons);
        assert!(s.reasons.iter().all(|r| !r.contains("another .basalt file")), "{:?}", s.reasons);
        assert!(s.warnings.iter().any(|w| w.contains("Unverified third-party pack") && w.contains("other.basalt")), "{:?}", s.warnings);
    }

    #[test]
    fn polystrata_names_the_ram_the_verified_run_had_as_a_label_only() {
        let l = ram_label(EngineId::Polystrata, Some(8_000_000_000)).expect("8 GB free is below the verified figure");
        assert_eq!(l.code, Code::QengRamShortfall);
        assert_eq!((l.params["needed"].as_u64(), l.params["free"].as_u64()), (Some(12_000_000_000), Some(8_000_000_000)));
        assert!(ram_label(EngineId::Polystrata, Some(12_000_000_000)).is_none(), "at the figure there is nothing to say");
        assert!(ram_label(EngineId::Polystrata, None).is_none(), "an unknown figure says nothing");
        // the label never becomes a refusal: no function here returns an error for it any more
        assert!(ram_label(EngineId::Strata, Some(1)).is_none());
    }

    #[test]
    fn only_polystrata_has_a_ram_need_and_the_ui_json_says_so() {
        assert!(ram_need(EngineId::Strata).is_none() && ram_need(EngineId::Basalt).is_none());
        assert!(ram_json(EngineId::Strata, Some(1)).is_null());
        let j = ram_json(EngineId::Polystrata, Some(5_000_000_000));
        assert_eq!((j["need_gb"].as_f64(), j["free_gb"].as_f64(), j["ok"].as_bool()), (Some(12.0), Some(5.0), Some(false)));
    }

    #[test]
    fn selecting_the_native_pack_model_plans_it_as_it_is_and_not_a_conversion() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let lib = plinth_engines::Library::new(&root);
        let entry = plinth_engines::basalt::native_pack::model_entry(&lib);
        std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
        std::fs::File::create(&entry).unwrap().set_len(plinth_engines::basalt::native_pack::SIZE_BYTES).unwrap();
        plinth_engines::model_digest::record(&lib, &entry, plinth_engines::basalt::native_pack::SHA256, plinth_engines::model_digest::Origin::Download).unwrap();
        let app = App::for_test(&root);
        let gpu = plinth_engines::GpuFacts { name: "RTX 5070 Ti".into(), vendor: plinth_engines::GpuVendor::Nvidia, vram_total_mib: 16_303, vram_free_mib: Some(16_000), compute_capability: Some((12, 0)), driver_version: Some("621.40".into()), uuid: None };
        let facts = HardwareFacts { gpus: vec![gpu], ram_total_bytes: 32 << 30, ram_free_bytes: None };
        let q = plan_blocking(&app, &root, EngineId::Basalt, &entry, &facts, Some(1 << 40), &plinth_engines::NoProgress).unwrap_or_else(|e| panic!("{}", e.plain()));
        let np = &q.json["native_pack"];
        assert_eq!(np["selected"], json!(true), "{}", q.json);
        assert_eq!(np["state"], json!("ready"));
        assert_eq!(np["model_name"], json!(plinth_engines::basalt::native_pack::MODEL_NAME));
        assert_eq!(np["model_path"], json!(entry.to_string_lossy()));
        assert_eq!(q.json["needs_convert"], json!(false), "the pack is run as it is");
        assert_eq!(q.json["write_gb"], json!(0.0));
        assert_eq!(q.json["inputs"]["hashed"], json!(true));
        assert!(q.json["derived"].is_null(), "{}", q.json);
        assert!(np.get("confirm").is_none(), "nothing is downloaded or written for this model");
    }

    #[test]
    fn a_gguf_plan_offers_the_native_pack_as_another_model_and_keeps_its_own_conversion() {
        // the native pack's confirm block is measured against PLINTH_MAX_NEW_BYTES, which a parent may have set: plan without one
        let _e = BudgetEnv::unset();
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let dir = root.join("models").join("SC117").join("Qwen4-35B-A3B").join("main");
        // the file name makes it the model the pack is for; the plan reads its header
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("Qwen4-35B-A3B.gguf");
        let mut b = b"GGUF".to_vec();
        b.extend(3u32.to_le_bytes());
        b.extend(0u64.to_le_bytes());
        b.extend(0u64.to_le_bytes());
        b.extend(vec![1u8; 64]);
        std::fs::write(&f, b).unwrap();
        let app = App::for_test(&root);
        let gpu = plinth_engines::GpuFacts { name: "RTX 5070 Ti".into(), vendor: plinth_engines::GpuVendor::Nvidia, vram_total_mib: 16_303, vram_free_mib: Some(16_000), compute_capability: Some((12, 0)), driver_version: Some("621.40".into()), uuid: None };
        let facts = HardwareFacts { gpus: vec![gpu], ram_total_bytes: 32 << 30, ram_free_bytes: None };
        let q = plan_blocking(&app, &root, EngineId::Basalt, &f, &facts, Some(1 << 40), &plinth_engines::NoProgress).unwrap_or_else(|e| panic!("{}", e.plain()));
        let np = &q.json["native_pack"];
        assert_eq!(np["recommended"], json!(true), "{}", q.json);
        assert_eq!(np["state"], json!("missing"));
        assert_eq!(np["route"], json!("full"), "no official base pack is in the library");
        assert_eq!(np["download_bytes"], json!(plinth_engines::basalt::native_pack::SIZE_BYTES));
        assert_eq!(np["write_bytes"], json!(0));
        assert_eq!(np["sha256"], json!(plinth_engines::basalt::native_pack::SHA256));
        assert_eq!(np["requires"], json!(plinth_engines::basalt::native_pack::REQUIRES));
        assert_eq!(np["confirm"]["required"], json!(true));
        assert!(np["confirm"]["refused"].is_null());
        assert_eq!(np["speed"]["decode_tok_s"], json!(plinth_engines::basalt::native_pack::MTP_DECODE_TOK_S));
        // and the conversion plan is still the fallback that the page shows behind the recommendation
        assert_eq!(q.json["needs_convert"], json!(true));
    }
}

#[cfg(test)]
mod write_cap_tests {
    use super::*;

    #[test]
    fn the_write_cap_is_what_the_user_approved_plus_what_an_interrupted_run_left_plus_the_folders_small_files() {
        let slack = plinth_engines::convert::CAP_SLACK;
        // a fresh run: the confirmed amount
        let fresh = json!({ "confirm": { "write_bytes": 25_000_000_000u64 }, "q4": { "derived": { "written_bytes": 0 } } });
        assert_eq!(approved_write_cap(&fresh), 25_000_000_000 + slack);
        // a resumed run: the approval is for what is still to write, and the finished steps already in the folder count too
        let resumed = json!({ "confirm": { "write_bytes": 800_000_000u64 }, "q4": { "derived": { "written_bytes": 24_125_226_112u64 } } });
        assert_eq!(approved_write_cap(&resumed), 800_000_000 + 24_125_226_112 + slack);
        // no conversion in the plan: the cap is the allowance alone
        assert_eq!(approved_write_cap(&json!({ "confirm": {} })), slack);
    }

    #[test]
    fn the_size_before_an_engine_is_installed_comes_from_the_model_not_from_the_reference_model() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("other.gguf");
        std::fs::write(&f, b"GGUF").unwrap();
        let m = ModelFiles { name: "other".into(), shards: vec![f], total_bytes: 4, facts: Default::default(), companions: vec![] };
        let lib = EngLibrary::new(t.path().join("lib"));
        let basalt_size = estimated_write(&lib, EngineId::Basalt, &m);
        assert_ne!(basalt_size, basalt::PACK_BYTES);
        assert!(basalt_size < basalt::PACK_BYTES, "a 4-byte file does not need the reference model's 36.9 GB: {basalt_size}");
        let strata_size = estimated_write(&lib, EngineId::Strata, &m);
        assert!(strata_size < 24_900_000_000, "{strata_size}");
        // a Strata native pack needs only its small tokenizer conversion, sized from the files it reads
        let pack = t.path().join("p.strata");
        std::fs::write(&pack, b"x").unwrap();
        let tok = t.path().join("tokenizer.json");
        std::fs::write(&tok, vec![0u8; 1_000_000]).unwrap();
        let native = ModelFiles { name: "p".into(), shards: vec![pack], total_bytes: 1, facts: Default::default(), companions: vec![tok] };
        assert_eq!(estimated_write(&lib, EngineId::Strata, &native), 3_000_000 + (16 << 20));
    }

    #[test]
    fn the_identity_of_the_files_the_user_approved_is_read_back_from_the_plan_and_absent_without_one() {
        let approved = json!({ "q4": { "inputs": { "id": "ab", "hashed": true } } });
        let i = approved_inputs(&approved).unwrap();
        assert_eq!((i.id.as_str(), i.hashed), ("ab", true));
        // a plan made before the identity existed, or one of an engine that is not installed yet, has none: nothing to compare
        assert!(approved_inputs(&json!({ "q4": { "inputs": null } })).is_none());
        assert!(approved_inputs(&json!({ "q4": {} })).is_none());
    }
}

// ---- a native pack's tokenizer is asked for before it is converted, and held to the approved cap -------------------------------

/// The start check (`ready_or_explain`) and the prepare run (`plan` + the cap the user approved + `prepare`) of a Strata native pack
/// whose tokenizer is not converted yet. A stand-in `strata_tokenizer.py` writes a sparse `tokenizer.json` of a chosen size, run by a
/// real Python (`PLINTH_TEST_PYTHON`, else `python` or `py`; with none the tests say so and pass). No model is read.
#[cfg(test)]
mod native_tokenizer_tests {
    use super::budget_env::BudgetEnv;
    use super::*;

    const FAKE_TOKENIZER_PY: &str = "import os, pathlib\n\ndef extract_hf(s, o, pre=None):\n    n = int((pathlib.Path(s) / 'size.txt').read_text())\n    d = pathlib.Path(o) / 'tokenizer'\n    d.mkdir(parents=True, exist_ok=True)\n    with open(d / 'tokenizer.json', 'wb') as f:\n        f.truncate(n)\n";

    fn python() -> Option<PathBuf> {
        let mut candidates: Vec<String> = Vec::new();
        if let Ok(p) = std::env::var("PLINTH_TEST_PYTHON") {
            candidates.push(p);
        }
        candidates.extend(["python".to_string(), "py".to_string()]);
        plinth_runtime::dialogs::no_system_error_dialogs();
        candidates.into_iter().find(|c| std::process::Command::new(c).arg("--version").output().map(|o| o.status.success()).unwrap_or(false)).map(PathBuf::from)
    }

    struct Fx {
        _t: tempfile::TempDir,
        root: PathBuf,
        pack: PathBuf,
    }

    /// The plan page's step before it shows an approval: the pack and the PLE table are read once (the tokenizer files on every plan), so
    /// the plan's identity is of content and not a preview. A plan that was not read that way cannot be approved and is not carried out,
    /// which is what the start check says on its own (see [`approved_identity_tests::a_plan_with_no_identity_of_content_cannot_be_approved`]).
    fn resolve_for_approval(fx: &Fx) {
        let model = model_files(&fx.pack).unwrap_or_else(|e| panic!("{}", e.plain()));
        resolve_model_for_approval(&fx.root, &model, &plinth_engines::NoProgress).unwrap_or_else(|e| panic!("{}", e.plain()));
    }

    fn fixture(python: &Path, tokenizer_bytes: u64) -> Fx {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let build = root.join("engines").join("strata").join("0.1.74-cuda13");
        std::fs::create_dir_all(&build).unwrap();
        std::fs::write(build.join("strata-q4-lite.exe"), b"exe").unwrap();
        let ctl = t.path().join("ctl-strata");
        std::fs::create_dir_all(ctl.join("tools")).unwrap();
        std::fs::create_dir_all(ctl.join("serve")).unwrap();
        std::fs::write(ctl.join("tools").join("strata_tokenizer.py"), FAKE_TOKENIZER_PY).unwrap();
        std::fs::write(ctl.join("serve").join("server.py"), "# strata-poly").unwrap();
        std::fs::write(
            build.join("engine.json"),
            json!({
                "engine": "strata", "version": "0.1.74", "backend": "cuda13", "commit": null, "mode": "downloaded", "server_exe": "strata-q4-lite.exe", "bin_dir": "",
                "components": { "python": python.to_string_lossy(), "control_dir": ctl.to_string_lossy() }, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(build.join("derived-identity.json"), json!({ "control_version": "strata-control 0.1.74" }).to_string()).unwrap();
        let dir = t.path().join("model");
        std::fs::create_dir_all(dir.join("tokenizer")).unwrap();
        let pack = dir.join("m.strata");
        std::fs::write(&pack, b"pack").unwrap();
        let mut header = b"GGUF".to_vec();
        header.extend(3u32.to_le_bytes());
        header.extend(0u64.to_le_bytes());
        header.extend(0u64.to_le_bytes());
        std::fs::write(dir.join(plinth_engines::qwen4::NATIVE_PLE.file_name()), header).unwrap();
        for p in plinth_engines::qwen4::NATIVE_TOKENIZER.iter() {
            std::fs::write(dir.join("tokenizer").join(p.file_name()), format!("tokenizer file {}", p.file_name())).unwrap();
        }
        std::fs::write(dir.join("tokenizer").join("size.txt"), tokenizer_bytes.to_string()).unwrap();
        Fx { _t: t, root, pack }
    }

    #[test]
    fn a_start_with_the_tokenizer_not_converted_is_refused_until_it_was_approved_and_converted() {
        let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
        let _e = BudgetEnv::unset();
        let fx = fixture(&py, 3_000_000);
        let app = App::for_test(&fx.root);
        resolve_for_approval(&fx);
        // no approval was given: a start does not begin the conversion by itself
        let e = ready_or_explain(&app, &fx.root, EngineId::Strata, &fx.pack, &HardwareFacts::default()).unwrap_err();
        assert_eq!(e.coded.code, Code::QengNeedsConvert, "{}", e.plain());
        assert!(e.coded.params["size"].as_u64().unwrap() >= 16 << 20, "the plan names the size to approve: {:?}", e.coded.params);
        assert!(!fx.root.join("derived").join("strata").exists() || std::fs::read_dir(fx.root.join("derived").join("strata")).unwrap().next().is_none(), "nothing was converted");
        // the plan the dialog shows has the conversion in it, with a size to approve
        let gpu = plinth_engines::GpuFacts { name: "RTX 5070 Ti".into(), vendor: plinth_engines::GpuVendor::Nvidia, vram_total_mib: 16_303, vram_free_mib: Some(16_000), compute_capability: Some((12, 0)), driver_version: Some("621.40".into()), uuid: None };
        let facts = HardwareFacts { gpus: vec![gpu], ram_total_bytes: 32 << 30, ram_free_bytes: None };
        let q = plan_blocking(&app, &fx.root, EngineId::Strata, &fx.pack, &facts, None, &plinth_engines::NoProgress).unwrap_or_else(|e| panic!("{}", e.plain()));
        assert_eq!(q.json["derived"]["state"], "missing", "{}", q.json);
        assert!(q.json["needs_convert"].as_bool().unwrap_or(false) && q.big.write_bytes >= 16 << 20, "{}", q.json);
        // the identity of the tokenizer files is part of what the user approves
        let approved = approved_inputs(&json!({ "q4": q.json.clone() })).expect("a native plan's identity reaches the approval");
        assert!(approved.hashed);
        // approved at the plan's own size: the conversion runs, and the start check passes afterwards
        let a = make(&app, &fx.root, EngineId::Strata).unwrap_or_else(|e| panic!("{}", e.plain()));
        let model = model_files(&fx.pack).unwrap_or_else(|e| panic!("{}", e.plain()));
        let mut plan = a.plan(&model, &LaunchOptions::default()).unwrap();
        let need = plan.derived.as_ref().expect("a conversion to approve").needs_bytes;
        plan.write_cap = Some(approved_write_cap(&json!({ "confirm": { "write_bytes": need }, "q4": { "derived": { "written_bytes": 0 } } })));
        plinth_engines::qwen4::check_against_approved(&approved, &plan).unwrap_or_else(|e| panic!("the files are the ones approved: {e}"));
        a.prepare(&plan, &plinth_engines::NoProgress).unwrap();
        assert!(ready_or_explain(&app, &fx.root, EngineId::Strata, &fx.pack, &HardwareFacts::default()).is_ok());
        // a tokenizer file replaced after the approval is not the approved one: the run is refused before it converts
        std::fs::write(&model.companions[0], b"another template").unwrap();
        let later = a.plan(&model, &LaunchOptions::default()).unwrap();
        let e = plinth_engines::qwen4::check_against_approved(&approved, &later).unwrap_err();
        assert_eq!(errors::from_engines(&e).coded.code, Code::PlanInputChanged, "{e}");
    }

    #[test]
    fn the_reuse_path_where_nothing_is_converted_is_held_to_the_approved_files_too() {
        let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
        let _e = BudgetEnv::unset();
        let fx = fixture(&py, 1_000_000);
        let app = App::for_test(&fx.root);
        resolve_for_approval(&fx);
        let gpu = plinth_engines::GpuFacts { name: "RTX 5070 Ti".into(), vendor: plinth_engines::GpuVendor::Nvidia, vram_total_mib: 16_303, vram_free_mib: Some(16_000), compute_capability: Some((12, 0)), driver_version: Some("621.40".into()), uuid: None };
        let facts = HardwareFacts { gpus: vec![gpu], ram_total_bytes: 32 << 30, ram_free_bytes: None };
        let approved = approved_inputs(&json!({ "q4": plan_blocking(&app, &fx.root, EngineId::Strata, &fx.pack, &facts, None, &plinth_engines::NoProgress).unwrap_or_else(|e| panic!("{}", e.plain())).json })).unwrap();
        let a = make(&app, &fx.root, EngineId::Strata).unwrap_or_else(|e| panic!("{}", e.plain()));
        let model = model_files(&fx.pack).unwrap_or_else(|e| panic!("{}", e.plain()));
        let mut plan = a.plan(&model, &LaunchOptions::default()).unwrap();
        plan.write_cap = Some(approved_write_cap(&json!({ "confirm": { "write_bytes": plan.derived.as_ref().unwrap().needs_bytes }, "q4": { "derived": { "written_bytes": 0 } } })));
        a.prepare(&plan, &plinth_engines::NoProgress).unwrap();
        // the tokenizer is converted: the run has nothing to convert and takes the reuse path, and the files are still the approved ones
        let again = plan_blocking(&app, &fx.root, EngineId::Strata, &fx.pack, &facts, None, &plinth_engines::NoProgress).unwrap_or_else(|e| panic!("{}", e.plain()));
        assert_eq!(again.big.write_bytes, 0, "{}", again.json);
        assert_eq!(approved_inputs(&json!({ "q4": again.json })).unwrap(), approved, "the identity does not change with what is converted");
        hold_to_approved(&fx.root, &fx.pack, Some(&approved)).unwrap_or_else(|u| panic!("{}", u.plain()));
        // a file put in place of an approved one before the reuse is refused: the converted files are not used for other input
        std::fs::write(&model.companions[0], b"another template").unwrap();
        let e = hold_to_approved(&fx.root, &fx.pack, Some(&approved)).unwrap_err();
        assert_eq!(e.coded.code, Code::PlanInputChanged, "{}", e.plain());
    }

    #[test]
    fn a_small_approved_cap_stops_the_native_tokenizer_and_nothing_is_stamped() {
        let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
        let _e = BudgetEnv::unset();
        let fx = fixture(&py, 5_000_000);
        let app = App::for_test(&fx.root);
        resolve_for_approval(&fx);
        let a = make(&app, &fx.root, EngineId::Strata).unwrap_or_else(|e| panic!("{}", e.plain()));
        let model = model_files(&fx.pack).unwrap_or_else(|e| panic!("{}", e.plain()));
        let mut plan = a.plan(&model, &LaunchOptions::default()).unwrap();
        // the user approved 1 MB: the run stops past it
        plan.write_cap = Some(approved_write_cap(&json!({ "confirm": { "write_bytes": 1_000_000 }, "q4": { "derived": { "written_bytes": 0 } } })) - plinth_engines::convert::CAP_SLACK);
        let e = a.prepare(&plan, &plinth_engines::NoProgress).unwrap_err();
        let u = errors::from_engines(&e);
        assert_eq!(u.coded.code, Code::ConvertWriteCapReached, "{}", u.plain());
        let err = ready_or_explain(&app, &fx.root, EngineId::Strata, &fx.pack, &HardwareFacts::default()).unwrap_err();
        assert_eq!(err.coded.code, Code::QengNeedsConvert, "a stopped conversion is not used: {}", err.plain());
    }

    #[test]
    fn the_global_disk_budget_applies_to_the_native_tokenizer_started_from_the_app() {
        let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
        let _e = BudgetEnv::set("1000000");
        let fx = fixture(&py, 50_000_000);
        let app = App::for_test(&fx.root);
        resolve_for_approval(&fx);
        let a = make(&app, &fx.root, EngineId::Strata).unwrap_or_else(|e| panic!("{}", e.plain()));
        let model = model_files(&fx.pack).unwrap_or_else(|e| panic!("{}", e.plain()));
        let mut plan = a.plan(&model, &LaunchOptions::default()).unwrap();
        plan.write_cap = Some(approved_write_cap(&json!({ "confirm": { "write_bytes": plan.derived.as_ref().unwrap().needs_bytes }, "q4": { "derived": { "written_bytes": 0 } } })));
        let result = a.prepare(&plan, &plinth_engines::NoProgress);
        let e = result.unwrap_err();
        let u = errors::from_engines(&e);
        assert!(u.coded.code.as_str().starts_with("budget_"), "{} ({:?})", u.plain(), u.coded.code);
        let err = ready_or_explain(&app, &fx.root, EngineId::Strata, &fx.pack, &HardwareFacts::default()).unwrap_err();
        assert_eq!(err.coded.code, Code::QengNeedsConvert);
    }
}

// ---- the identity the user approves is of content, the same before any engine is installed, and every step holds the files to it -----

/// The approved identity of a model (`q4.inputs` of the plan) on each path of a run: first install (no engine yet), reuse (nothing
/// converted), convert, and the start that looks the model up again by name. No model is read: GGUF files here are headers only.
#[cfg(test)]
mod approved_identity_tests {
    use super::*;
    use plinth_engines::types::InputIdentity;

    /// A GGUF file with only a header (the three counts are zero) and `fill` after it: the content differs, the size does not.
    fn gguf(dir: &Path, name: &str, fill: u8) -> PathBuf {
        let mut b = b"GGUF".to_vec();
        b.extend(3u32.to_le_bytes());
        b.extend(0u64.to_le_bytes());
        b.extend(0u64.to_le_bytes());
        b.extend(vec![fill; 64]);
        std::fs::create_dir_all(dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, b).unwrap();
        p
    }

    /// A native pack with its four tokenizer files and no engine installed anywhere.
    fn native_pack(t: &Path, fill: &str) -> PathBuf {
        let dir = t.join("model");
        std::fs::create_dir_all(dir.join("tokenizer")).unwrap();
        let pack = dir.join("m.strata");
        std::fs::write(&pack, b"pack").unwrap();
        let mut header = b"GGUF".to_vec();
        header.extend(3u32.to_le_bytes());
        header.extend(0u64.to_le_bytes());
        header.extend(0u64.to_le_bytes());
        std::fs::write(dir.join(plinth_engines::qwen4::NATIVE_PLE.file_name()), header).unwrap();
        for p in plinth_engines::qwen4::NATIVE_TOKENIZER.iter() {
            std::fs::write(dir.join("tokenizer").join(p.file_name()), format!("{fill} {}", p.file_name())).unwrap();
        }
        pack
    }

    fn code(u: &UiErr) -> Code {
        u.coded.code
    }

    /// The read the desktop does before a plan is shown: the files Plinth has no digest for, once, by content.
    fn read_model(root: &Path, model_path: &Path) {
        let model = model_files(model_path).unwrap_or_else(|u| panic!("{}", u.plain()));
        resolve_model_for_approval(root, &model, &plinth_engines::NoProgress).unwrap_or_else(|u| panic!("{}", u.plain()));
    }

    #[test]
    fn a_first_install_plan_has_an_identity_of_content_and_a_changed_input_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let pack = native_pack(t.path(), "a");
        let app = App::for_test(&root);
        let gpu = plinth_engines::GpuFacts { name: "RTX 5070 Ti".into(), vendor: plinth_engines::GpuVendor::Nvidia, vram_total_mib: 16_303, vram_free_mib: Some(16_000), compute_capability: Some((12, 0)), driver_version: Some("621.40".into()), uuid: None };
        let facts = HardwareFacts { gpus: vec![gpu], ram_total_bytes: 32 << 30, ram_free_bytes: None };
        // the read the desktop does before it makes a plan: the pack, its PLE table and its tokenizer files, once, by content
        read_model(&root, &pack);
        // no engine is installed: the plan still names the files by content
        let q = plan_blocking(&app, &root, EngineId::Strata, &pack, &facts, None, &plinth_engines::NoProgress).unwrap_or_else(|e| panic!("{}", e.plain()));
        assert_eq!(q.json["engine_install"]["needed"], json!(true), "{}", q.json);
        assert!(!q.json["inputs"].is_null(), "an engine that is not installed yet does not make the identity null: {}", q.json);
        let approved = check_approvable(&json!({ "q4": q.json.clone() }), "m").unwrap_or_else(|u| panic!("{}", u.plain()));
        assert!(approved.hashed);
        // the same identity as with no plan at all: it belongs to the files
        assert_eq!(identity_now(&EngLibrary::new(&root), &model_files(&pack).unwrap_or_else(|u| panic!("{}", u.plain()))).unwrap_or_else(|u| panic!("{}", u.plain())), approved);
        hold_to_approved(&root, &pack, Some(&approved)).unwrap_or_else(|u| panic!("{}", u.plain()));
        // a tokenizer file that is not the approved one: refused, with the code that says to plan again
        let tok = pack.parent().unwrap().join("tokenizer").join(plinth_engines::qwen4::NATIVE_TOKENIZER[0].file_name());
        std::fs::write(&tok, "another template").unwrap();
        let e = hold_to_approved(&root, &pack, Some(&approved)).unwrap_err();
        assert_eq!(code(&e), Code::PlanInputChanged, "{}", e.plain());
        // and another pack in the same place is not the approved one either
        let other = native_pack(t.path(), "b");
        assert_eq!(other, pack);
        assert_eq!(code(&hold_to_approved(&root, &pack, Some(&approved)).unwrap_err()), Code::PlanInputChanged);
    }

    #[test]
    fn a_native_pack_or_a_ple_replaced_after_approval_is_refused_on_reuse_and_at_the_start() {
        for which in ["pack", "ple"] {
            let t = tempfile::tempdir().unwrap();
            let root = t.path().join("lib");
            let pack = native_pack(t.path(), "a");
            let app = App::for_test(&root);
            let gpu = plinth_engines::GpuFacts { name: "RTX 5070 Ti".into(), vendor: plinth_engines::GpuVendor::Nvidia, vram_total_mib: 16_303, vram_free_mib: Some(16_000), compute_capability: Some((12, 0)), driver_version: Some("621.40".into()), uuid: None };
            let facts = HardwareFacts { gpus: vec![gpu], ram_total_bytes: 32 << 30, ram_free_bytes: None };
            read_model(&root, &pack);
            let q = plan_blocking(&app, &root, EngineId::Strata, &pack, &facts, None, &plinth_engines::NoProgress).unwrap_or_else(|e| panic!("{}", e.plain()));
            let approved = check_approvable(&json!({ "q4": q.json.clone() }), "m").unwrap_or_else(|u| panic!("{}", u.plain()));
            let model = model_files(&pack).unwrap_or_else(|u| panic!("{}", u.plain()));
            assert!(approved.hashed);
            // the package as approved: the run's reuse path (its check step) and the start that looks the model up again agree
            hold_to_approved(&root, &pack, Some(&approved)).unwrap_or_else(|u| panic!("{which}: {}", u.plain()));
            // only that file replaced, the four tokenizer files untouched (`plan_q4` read it, so its size and time are on record)
            match which {
                "pack" => std::fs::write(&model.shards[0], b"another model, another content").unwrap(),
                // the PLE table is a GGUF file: the replacement is another valid one (other bytes, other time)
                _ => {
                    gguf(model.shards[1].parent().unwrap(), plinth_engines::qwen4::NATIVE_PLE.file_name(), 2);
                }
            }
            // reuse: the files on disk are no longer the ones the plan was approved for
            let e = hold_to_approved(&root, &pack, Some(&approved)).unwrap_err();
            assert_eq!(code(&e), Code::PlanInputChanged, "{which}: {}", e.plain());
            assert_eq!(e.coded.params["model"], "m", "{which}");
            // read again (a fresh plan reads it), it is content, and still not the approved content
            read_model(&root, &pack);
            let now = identity_now(&EngLibrary::new(&root), &model_files(&pack).unwrap_or_else(|u| panic!("{}", u.plain()))).unwrap_or_else(|u| panic!("{which}: {}", u.plain()));
            assert!(now.hashed && now != approved, "{which}: the new file has a digest and it is another one");
            // the start after prepare: the start finds the model by name and holds it to the same approval, and the host holds its
            // own plan to it under its lock (the engines' host test covers that half)
            let e = hold_to_approved(&root, &pack, Some(&approved)).unwrap_err();
            assert_eq!(code(&e), Code::PlanInputChanged, "{which}: {}", e.plain());
        }
    }

    #[test]
    fn a_gguf_model_is_read_before_it_is_approved_and_a_swapped_file_is_refused_afterwards() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let lib = EngLibrary::new(&root);
        let f = gguf(&t.path().join("m"), "m.gguf", 1);
        let model = model_files(&f).unwrap_or_else(|u| panic!("{}", u.plain()));
        // nobody has read the file: its identity is a preview, which cannot be approved
        let preview = identity_now(&lib, &model).unwrap_or_else(|u| panic!("{}", u.plain()));
        assert!(!preview.hashed);
        let e = check_approvable(&json!({ "q4": { "inputs": preview } }), "m").unwrap_err();
        assert_eq!(code(&e), Code::PlanInputsUnresolved, "{}", e.plain());
        assert_eq!(code(&hold_to_approved(&root, &f, Some(&preview)).unwrap_err()), Code::PlanInputsUnresolved);
        // read once before the plan is shown, it can be approved, and it is the same identity at every later step
        read_model(&root, &f);
        let approved = check_approvable(&json!({ "q4": { "inputs": identity_now(&lib, &model).unwrap_or_else(|u| panic!("{}", u.plain())) } }), "m").unwrap_or_else(|u| panic!("{}", u.plain()));
        assert!(approved.hashed);
        hold_to_approved(&root, &f, Some(&approved)).unwrap_or_else(|u| panic!("{}", u.plain()));
        // another file of the same size takes its place after the approval (a swap after prepare): refused
        gguf(&t.path().join("m"), "m.gguf", 2);
        let e = hold_to_approved(&root, &f, Some(&approved)).unwrap_err();
        assert_eq!(code(&e), Code::PlanInputChanged, "{}", e.plain());
    }

    #[test]
    fn a_plan_with_no_identity_of_content_cannot_be_approved() {
        for plan in [json!({ "q4": {} }), json!({ "q4": { "inputs": null } }), json!({ "q4": { "inputs": { "id": "ab", "hashed": false } } })] {
            let e = check_approvable(&plan, "m").unwrap_err();
            assert_eq!(code(&e), Code::PlanInputsUnresolved, "{plan}");
            assert_eq!(e.coded.params["model"], "m");
        }
        let ok = check_approvable(&json!({ "q4": { "inputs": { "id": "ab", "hashed": true } } }), "m").unwrap_or_else(|u| panic!("{}", u.plain()));
        assert_eq!(ok, InputIdentity { id: "ab".into(), hashed: true });
        // no approval at all is not "nothing to compare": every step refuses it
        let t = tempfile::tempdir().unwrap();
        let f = gguf(t.path(), "m.gguf", 1);
        assert_eq!(code(&hold_to_approved(t.path(), &f, None).unwrap_err()), Code::PlanInputsUnresolved);
    }
}

// ---- a Basalt pack checked under an older rule needs 0 new bytes and is still checked again -------------------------------

/// A pack whose stamp names no verify rule is planned as `missing` with 0 new bytes (the body is kept and only its checks are left).
/// Both prepare modes must run those checks: the convert step is decided from the derived state and the steps left, never from the byte
/// count. No engine is started and no model is converted: the checks are run by `examples/fake_python.rs` (plinth-engines), and only the
/// pack's bytes and modification time are looked at.
#[cfg(test)]
mod old_rule_pack_tests {
    use super::*;
    use plinth_engines::basalt::{self, BasaltAdapter, CONVERTER_FILES, PACK_NAME};

    /// A GGUF file with only a header (the three counts are zero) and `fill` after it.
    fn gguf(dir: &Path, name: &str, fill: u8) -> PathBuf {
        let mut b = b"GGUF".to_vec();
        b.extend(3u32.to_le_bytes());
        b.extend(0u64.to_le_bytes());
        b.extend(0u64.to_le_bytes());
        b.extend(vec![fill; 64]);
        std::fs::create_dir_all(dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, b).unwrap();
        p
    }

    /// The stand-in Python a Basalt build's checks are run with (`crates/plinth-engines/examples/fake_python.rs`).
    fn fake_python() -> PathBuf {
        let me = std::env::current_exe().unwrap();
        for a in me.ancestors().skip(1) {
            let p = a.join("examples").join("fake_python.exe");
            if p.is_file() {
                return p;
            }
        }
        panic!("fake_python.exe was not found above {}: run `cargo build --examples -p plinth-engines` first (cargo test -p plinth-engines builds it too)", me.display());
    }

    /// A library with the Basalt v0.7.0 build (whose Python is the stand-in) and a model, with a pack stamped the way an older build
    /// left it: its files are there and the stamp names no verify rule.
    fn library_with_an_old_rule_pack(t: &Path, python: &Path) -> (PathBuf, PathBuf) {
        let root = t.join("lib");
        let lib = EngLibrary::new(&root);
        let build = lib.build_dir(EngineId::Basalt, "v0.7.0-cuda13");
        std::fs::create_dir_all(build.join("src").join("bin")).unwrap();
        std::fs::write(build.join("src").join("bin").join("basalt.exe"), b"exe").unwrap();
        std::fs::create_dir_all(build.join("tools")).unwrap();
        std::fs::write(build.join("tools").join("model_file.py"), "VERSION = 2\n").unwrap();
        let conv = build.join("converter");
        for f in CONVERTER_FILES {
            let p = conv.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, format!("# {f}")).unwrap();
        }
        std::fs::write(
            build.join("engine.json"),
            json!({
                "engine": "basalt", "version": "v0.7.0", "backend": "cuda13", "commit": null, "mode": "downloaded",
                "server_exe": "src/bin/basalt.exe", "bin_dir": "src/bin",
                "components": { "converter_dir": conv.to_string_lossy(), "python": python.to_string_lossy() },
                "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
            })
            .to_string(),
        )
        .unwrap();
        let model = gguf(&t.join("m"), "m.gguf", 1);
        // the files the plan is approved for are read once, as the plan page does before it shows the approval
        let m = model_files(&model).unwrap_or_else(|u| panic!("{}", u.plain()));
        resolve_model_for_approval(&root, &m, &plinth_engines::NoProgress).unwrap_or_else(|u| panic!("{}", u.plain()));
        let a = BasaltAdapter::new(lib.clone());
        let b = a.installed().into_iter().next().expect("the build is in the library");
        let (dir, _) = a.pack_status_for(&b, &m, None).unwrap_or_else(|e| panic!("{e}"));
        std::fs::create_dir_all(&dir).unwrap();
        let pack = dir.join(PACK_NAME);
        let mut head = b"BASALTMF".to_vec();
        head.extend(2u32.to_le_bytes());
        head.extend([0u8; 52]);
        std::fs::write(&pack, &head).unwrap();
        // the stamp of a build that did not know the verify rule: its files are there, and its checks have to run again
        plinth_core::fingerprint::write_stamp(&dir, &a.pack_inputs_for(&b, &m, None).unwrap_or_else(|e| panic!("{e}")), &[pack]).unwrap();
        assert!(!basalt::pack_verified(&dir), "a stamp without the rule is not a pack the current checks accepted");
        (root, model)
    }

    fn facts() -> HardwareFacts {
        let gpu = plinth_engines::GpuFacts { name: "RTX 5070 Ti".into(), vendor: plinth_engines::GpuVendor::Nvidia, vram_total_mib: 16_303, vram_free_mib: Some(16_000), compute_capability: Some((12, 0)), driver_version: Some("621.40".into()), uuid: None };
        HardwareFacts { gpus: vec![gpu], ram_total_bytes: 32 << 30, ram_free_bytes: None }
    }

    /// `(bytes, modification time)` of the pack of this model: the body must be the same file after the checks, not a converted one.
    fn pack_body(root: &Path, model_path: &Path) -> (Vec<u8>, std::time::SystemTime) {
        let lib = EngLibrary::new(root);
        let a = BasaltAdapter::new(lib);
        let b = a.installed().into_iter().next().expect("the build");
        let m = model_files(model_path).unwrap_or_else(|u| panic!("{}", u.plain()));
        let dir = a.pack_status_for(&b, &m, None).unwrap_or_else(|e| panic!("{e}")).0;
        let pack = dir.join(PACK_NAME);
        (std::fs::read(&pack).unwrap(), std::fs::metadata(&pack).unwrap().modified().unwrap())
    }

    #[test]
    fn both_prepare_modes_check_an_old_rule_pack_again_without_touching_its_body() {
        let python = fake_python();
        for mode in ["prepare_only", "prepare_and_start"] {
            let t = tempfile::tempdir().unwrap();
            let (root, model) = library_with_an_old_rule_pack(t.path(), &python);
            let app = std::sync::Arc::new(App::for_test(&root));
            let before = pack_body(&root, &model);
            // the plan the person approves: the checks are left (0 new bytes), so the conversion step has work
            let q = plan_blocking(&app, &root, EngineId::Basalt, &model, &facts(), None, &plinth_engines::NoProgress).unwrap_or_else(|u| panic!("{}", u.plain()));
            assert_eq!(q.big.write_bytes, 0, "{mode}: an older-rule pack needs no new bytes: {}", q.json);
            assert_eq!(q.json["derived"]["state"], "missing", "{mode}: {}", q.json);
            assert!(q.needs_prepare, "{mode}: the state and the steps say there is work, not the byte count: {}", q.json);
            assert_eq!(q.json["needs_convert"], json!(true), "{mode}: {}", q.json);
            // a start does not begin the checks itself: the pack is not a result until they ran
            let e = ready_or_explain(&app, &root, EngineId::Basalt, &model, &HardwareFacts::default()).unwrap_err();
            assert_eq!(e.coded.code, Code::QengNeedsConvert, "{mode}: {}", e.plain());
            let approved = check_approvable(&json!({ "q4": q.json.clone() }), "m").unwrap_or_else(|u| panic!("{}", u.plain()));
            // the convert step of both modes: the same plan, the same cap, the same work decision
            let worked = prepare_step(&app, &root, EngineId::Basalt, &model, &HardwareFacts::default(), &approved, approved_write_cap(&q.json), &plinth_engines::NoProgress)
                .unwrap_or_else(|e| panic!("{mode}: {e}"));
            assert!(worked, "{mode}: the checks ran, although the plan needs 0 new bytes");
            // the pack is stamped under the rule in force, and its body is the same file
            let lib = EngLibrary::new(&root);
            let a = BasaltAdapter::new(lib);
            let b = a.installed().into_iter().next().expect("the build");
            let m = model_files(&model).unwrap_or_else(|u| panic!("{}", u.plain()));
            let dir = a.pack_status_for(&b, &m, None).unwrap_or_else(|e| panic!("{e}")).0;
            assert!(basalt::pack_verified(&dir), "{mode}: the stamp names the rule in force");
            assert_eq!(pack_body(&root, &model), before, "{mode}: the pack's bytes and modification time are unchanged");
            // the start check both modes need passes now, and the plan has nothing left to do
            ready_or_explain(&app, &root, EngineId::Basalt, &model, &HardwareFacts::default()).unwrap_or_else(|u| panic!("{mode}: {}", u.plain()));
            let again = plan_blocking(&app, &root, EngineId::Basalt, &model, &facts(), None, &plinth_engines::NoProgress).unwrap_or_else(|u| panic!("{}", u.plain()));
            assert!(again.json["derived"].is_null() && !again.needs_prepare, "{mode}: {}", again.json);
            // running the convert step again does nothing
            let approved = check_approvable(&json!({ "q4": again.json.clone() }), "m").unwrap_or_else(|u| panic!("{}", u.plain()));
            assert!(!prepare_step(&app, &root, EngineId::Basalt, &model, &HardwareFacts::default(), &approved, approved_write_cap(&again.json), &plinth_engines::NoProgress).unwrap_or_else(|e| panic!("{mode}: {e}")));
        }
    }
}

#[cfg(test)]
mod ple_launch_regression_tests {
    use super::*;
    use plinth_engines::adapter::SideInputs;
    use plinth_engines::launchfile::{LaunchFile, LaunchFiles};
    use plinth_engines::modelmeta::{LaunchProfile, ModelStore};
    use plinth_engines::qwen4::PLE_TENSOR;
    use plinth_hub::gguf::builder::{GgufBuilder, V};
    use plinth_runtime::library::{ImportSidecar, ReferencedFile, IMPORT_SIDECAR};

    fn write(path: &Path, bytes: &[u8]) -> PathBuf {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
        path.to_path_buf()
    }

    fn model_gguf(path: &Path, fill: u8) -> PathBuf {
        let mut b = GgufBuilder::new()
            .kv("general.architecture", V::Str("llama".into()))
            .kv("llama.block_count", V::U32(2))
            .tensor("blk.0.attn_q.weight", &[4, 4], 0)
            .build(64);
        if let Some(last) = b.last_mut() {
            *last ^= fill;
        }
        write(path, &b)
    }

    fn ple_gguf(path: &Path, fill: u8) -> PathBuf {
        // A standalone Q8_0 table: 32-wide rows, 4 rows, one tensor filling the data section exactly.
        let need = (32 / 32 * 34 * 4) as usize;
        let mut b = GgufBuilder::new().tensor(PLE_TENSOR, &[32, 4], 8).build(0);
        b.extend(vec![fill; need]);
        write(path, &b)
    }

    fn facts() -> HardwareFacts {
        let gpu = plinth_engines::GpuFacts {
            name: "RTX 5070 Ti".into(),
            vendor: plinth_engines::GpuVendor::Nvidia,
            vram_total_mib: 16_303,
            vram_free_mib: Some(16_000),
            compute_capability: Some((12, 0)),
            driver_version: Some("621.40".into()),
            uuid: None,
        };
        HardwareFacts { gpus: vec![gpu], ram_total_bytes: 32 << 30, ram_free_bytes: None }
    }

    fn native_pack_in(lib_root: &Path) -> (PathBuf, PathBuf, String) {
        let dir = lib_root.join("models/ws429test/native/main");
        std::fs::create_dir_all(dir.join("tokenizer")).unwrap();
        std::fs::create_dir_all(dir.join("MTP")).unwrap();
        let main = dir.join(plinth_core::native::PACK);
        std::fs::write(&main, b"pack").unwrap();
        let mut header = b"GGUF".to_vec();
        header.extend(3u32.to_le_bytes());
        header.extend(0u64.to_le_bytes());
        header.extend(0u64.to_le_bytes());
        std::fs::write(dir.join(plinth_engines::qwen4::NATIVE_PLE.file_name()), &header).unwrap();
        for p in plinth_engines::qwen4::NATIVE_TOKENIZER.iter() {
            std::fs::write(dir.join("tokenizer").join(p.file_name()), format!("tok {}", p.file_name())).unwrap();
        }
        let draft = write(&dir.join("MTP/Qwen4-35B-A3B-MTP-ptq-Q4_K_M.strata"), b"draft");
        let main_id = format!("ws429test/native/main/{}", plinth_core::native::PACK);
        (main, draft, main_id)
    }

    #[test]
    fn preparation_resolves_ple_from_default_profile_and_reuses_it_for_approval() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let lib = EngLibrary::new(&root);
        let model_path = model_gguf(&root.join("models/ws429test/plain/main/model.gguf"), 1);
        let ple_path = ple_gguf(&root.join("models/ws429test/shared/main/PLE.gguf"), 1);
        let model_id = "ws429test/plain/main/model.gguf";
        let store = ModelStore::new(&lib);
        let mut p = LaunchProfile::new("Strata PLE");
        p.engine = EngineId::Strata;
        p.ple_gguf = Some("ws429test/shared/main/PLE.gguf".into());
        store.save_profile(model_id, p).unwrap();
        store.set_default_profile(model_id, Some("Strata PLE")).unwrap();
        let side = SideInputs::for_engine(EngineId::Strata);
        let opts = ple_options(&lib, &root, &model_path, side).unwrap();
        assert_eq!(opts.ple_gguf.as_deref(), Some(ple_path.as_path()), "the default profile's PLE table is the one preparation uses");

        let model = model_files(&model_path).unwrap();
        resolve_model_for_approval_with_ple(&root, &model, Some(&ple_path), &plinth_engines::NoProgress).unwrap();
        let app = App::for_test(&root);
        let q = plan_blocking(&app, &root, EngineId::Strata, &model_path, &facts(), None, &plinth_engines::NoProgress)
            .unwrap_or_else(|u| panic!("{}", u.plain()));
        let approved = check_approvable(&json!({ "q4": q.json.clone() }), "model").unwrap_or_else(|u| panic!("{}", u.plain()));
        let expected = identity_now_with_ple(&lib, &model, Some(&ple_path)).unwrap_or_else(|u| panic!("{}", u.plain()));
        assert_eq!(approved, expected, "the preparation identity includes the PLE table the launch resolves");
        hold_to_approved_for_engine(&root, &model_path, EngineId::Strata, Some(&approved)).unwrap_or_else(|u| panic!("{}", u.plain()));
    }

    #[test]
    fn preparation_resolves_ple_from_the_launch_file() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let lib = EngLibrary::new(&root);
        let model_path = model_gguf(&root.join("models/ws429test/plain/main/model.gguf"), 1);
        let ple_path = ple_gguf(&root.join("models/ws429test/shared/main/PLE.gguf"), 1);
        let model_id = "ws429test/plain/main/model.gguf";
        let params = tempfile::tempdir().unwrap();
        let mut f = LaunchFile::new(model_id, EngineId::Strata);
        f.ple_gguf = Some("ws429test/shared/main/PLE.gguf".into());
        LaunchFiles::new(params.path()).write(model_id, &f, None, false).unwrap();
        let side = SideInputs::for_engine(EngineId::Strata);
        let resolved = effective_ple_with_params(&lib, &root, &model_path, EngineId::Strata, side, Some(params.path())).unwrap();
        assert_eq!(resolved.as_deref(), Some(ple_path.as_path()), "the launch file's PLE table is the one preparation uses");
        let launch = plinth_engines::modelmeta::resolve_launch_with_params(&lib, model_id, None, false, Some(params.path())).unwrap();
        assert_eq!(launch.ple.as_deref(), Some("ws429test/shared/main/PLE.gguf"));

        // The model's own saved setting wins over the launch file's reference, in preparation and in the
        // launch's shared resolver alike.
        let saved_path = ple_gguf(&root.join("models/ws429test/other/main/PLE2.gguf"), 2);
        ModelStore::new(&lib).set_ple_gguf(model_id, Some("ws429test/other/main/PLE2.gguf")).unwrap();
        let resolved_saved = effective_ple_with_params(&lib, &root, &model_path, EngineId::Strata, side, Some(params.path())).unwrap();
        assert_eq!(resolved_saved.as_deref(), Some(saved_path.as_path()), "the saved model setting wins over the launch file");
        let launched = ple_for_launch(&lib, &model_path, model_id, launch.ple.as_deref(), side).unwrap();
        assert_eq!(launched.as_deref(), Some(saved_path.as_path()), "the launch resolver applies the same model-setting precedence");
    }

    #[test]
    fn preparation_and_recheck_resolve_saved_ple_for_a_referenced_import() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let lib = EngLibrary::new(&root);
        let outside = t.path().join("outside-volume");
        let model_path = model_gguf(&outside.join("model.gguf"), 1);
        let folder = root.join("models/ws429test/ref/main");
        std::fs::create_dir_all(&folder).unwrap();
        let sidecar = ImportSidecar {
            schema: 1,
            source_folder: outside.clone(),
            imported_unix: 0,
            referenced: vec![ReferencedFile {
                path: "model.gguf".into(),
                absolute: model_path.canonicalize().unwrap(),
                size: std::fs::metadata(&model_path).unwrap().len(),
                sha256: "0".repeat(64),
            }],
        };
        std::fs::write(folder.join(IMPORT_SIDECAR), serde_json::to_vec(&sidecar).unwrap()).unwrap();
        let ple_path = ple_gguf(&root.join("models/ws429test/shared/main/PLE.gguf"), 1);
        let model_id = "ws429test/ref/main/model.gguf";
        let store = ModelStore::new(&lib);
        store.set_ple_gguf(model_id, Some("ws429test/shared/main/PLE.gguf")).unwrap();
        let side = SideInputs::for_engine(EngineId::Strata);
        let opts = ple_options(&lib, &root, &model_path, side).unwrap();
        assert_eq!(opts.ple_gguf.as_deref(), Some(ple_path.as_path()), "a referenced import keeps its saved PLE choice");

        let model = model_files(&model_path).unwrap();
        resolve_model_for_approval_with_ple(&root, &model, Some(&ple_path), &plinth_engines::NoProgress).unwrap();
        let app = App::for_test(&root);
        let q = plan_blocking(&app, &root, EngineId::Strata, &model_path, &facts(), None, &plinth_engines::NoProgress)
            .unwrap_or_else(|u| panic!("{}", u.plain()));
        let approved = check_approvable(&json!({ "q4": q.json.clone() }), "model").unwrap_or_else(|u| panic!("{}", u.plain()));
        let expected = identity_now_with_ple(&lib, &model, Some(&ple_path)).unwrap_or_else(|u| panic!("{}", u.plain()));
        assert_eq!(approved, expected);
        hold_to_approved_for_engine(&root, &model_path, EngineId::Strata, Some(&approved)).unwrap_or_else(|u| panic!("{}", u.plain()));
    }

    #[test]
    fn native_pack_ignores_an_obsolete_saved_ple_setting_in_prepare_recheck_and_launch() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let lib = EngLibrary::new(&root);
        let (pack, draft, main_id) = native_pack_in(&root);
        let stale = "ws429test/missing/main/gone.gguf";
        let main_folder = pack.parent().unwrap();
        let main_file = pack.file_name().unwrap().to_string_lossy().into_owned();
        std::fs::write(
            main_folder.join("plinth.model.json"),
            serde_json::json!({"schema": 1, "models": {main_file: {"ple_gguf": stale}}}).to_string(),
        )
        .unwrap();
        let draft_folder = draft.parent().unwrap();
        let draft_file = draft.file_name().unwrap().to_string_lossy().into_owned();
        std::fs::write(
            draft_folder.join("plinth.model.json"),
            serde_json::json!({"schema": 1, "models": {draft_file: {"ple_gguf": stale}}}).to_string(),
        )
        .unwrap();
        let side = SideInputs::for_engine(EngineId::Strata);
        let opts = ple_options(&lib, &root, &pack, side).unwrap_or_else(|u| panic!("{}", u.plain()));
        assert_eq!(opts.ple_gguf, None, "a native pack uses only its package's PLE companion, not a GGUF override");
        let draft_opts = ple_options(&lib, &root, &draft, side).unwrap_or_else(|u| panic!("{}", u.plain()));
        assert_eq!(draft_opts.ple_gguf, None, "a redirected companion selection follows the same native route gate");
        let draft_id = "ws429test/native/main/MTP/Qwen4-35B-A3B-MTP-ptq-Q4_K_M.strata";
        assert_eq!(ple_for_launch(&lib, &pack, &main_id, None, side).unwrap_or_else(|u| panic!("{}", u.plain())), None);
        assert_eq!(ple_for_launch(&lib, &draft, draft_id, None, side).unwrap_or_else(|u| panic!("{}", u.plain())), None);

        let model = model_files(&pack).unwrap();
        resolve_model_for_approval(&root, &model, &plinth_engines::NoProgress).unwrap_or_else(|u| panic!("{}", u.plain()));
        let app = App::for_test(&root);
        let q = plan_blocking(&app, &root, EngineId::Strata, &pack, &facts(), None, &plinth_engines::NoProgress)
            .unwrap_or_else(|u| panic!("{}", u.plain()));
        let approved = check_approvable(&json!({ "q4": q.json.clone() }), "m").unwrap_or_else(|u| panic!("{}", u.plain()));
        hold_to_approved_for_engine(&root, &pack, EngineId::Strata, Some(&approved)).unwrap_or_else(|u| panic!("{}", u.plain()));
        hold_to_approved_for_engine(&root, &draft, EngineId::Strata, Some(&approved)).unwrap_or_else(|u| panic!("{}", u.plain()));
    }

    #[test]
    fn a_named_profile_ignores_broken_plain_launch_settings_while_plain_launch_stays_strict() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let lib = EngLibrary::new(&root);
        let model_path = model_gguf(&root.join("models/ws429test/plain/main/model.gguf"), 1);
        let model_id = "ws429test/plain/main/model.gguf";
        let ple_path = ple_gguf(&root.join("models/ws429test/shared/main/PLE.gguf"), 1);
        let store = ModelStore::new(&lib);
        let mut good = LaunchProfile::new("Good named");
        good.engine = EngineId::Strata;
        good.ple_gguf = Some("ws429test/shared/main/PLE.gguf".into());
        store.save_profile(model_id, good).unwrap();
        let side = SideInputs::for_engine(EngineId::Strata);

        // A malformed per-model launch file blocks the ordinary launch, but an explicit named profile ignores it.
        let params = tempfile::tempdir().unwrap();
        let file = LaunchFiles::new(params.path()).path_for(model_id).unwrap();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, format!(r#"{{"schemaVersion": 1, "model": "{model_id}", "context": 9}}"#)).unwrap();
        let e = effective_ple_for_profile_with_params(&lib, &root, &model_path, EngineId::Strata, side, None, Some(params.path())).unwrap_err();
        assert_eq!(e.coded.code, Code::ParamsFileInvalid, "ordinary launch stays strict: {}", e.plain());
        let named = effective_ple_for_profile_with_params(&lib, &root, &model_path, EngineId::Strata, side, Some("Good named"), Some(params.path()))
            .unwrap_or_else(|u| panic!("the named profile does not read the broken launch file: {}", u.plain()));
        assert_eq!(named.as_deref(), Some(ple_path.as_path()), "the named profile resolves its own PLE table");
        std::fs::remove_file(&file).unwrap();

        // A default profile referencing a deleted PLE table blocks the ordinary launch, not an explicit named profile.
        let mut bad = LaunchProfile::new("Bad default");
        bad.engine = EngineId::Strata;
        bad.ple_gguf = Some("ws429test/missing/main/gone.gguf".into());
        store.save_profile(model_id, bad).unwrap();
        store.set_default_profile(model_id, Some("Bad default")).unwrap();
        let e = effective_ple_for_profile_with_params(&lib, &root, &model_path, EngineId::Strata, side, None, Some(params.path())).unwrap_err();
        assert_eq!(e.coded.code, Code::StrataNoPleSource, "ordinary launch still resolves and refuses the deleted default PLE: {}", e.plain());
        let named = effective_ple_for_profile_with_params(&lib, &root, &model_path, EngineId::Strata, side, Some("Good named"), Some(params.path()))
            .unwrap_or_else(|u| panic!("the named profile does not read the broken default profile: {}", u.plain()));
        assert_eq!(named.as_deref(), Some(ple_path.as_path()));
        let mut plain = LaunchProfile::new("Plain named");
        plain.engine = EngineId::Strata;
        store.save_profile(model_id, plain).unwrap();
        let plain = effective_ple_for_profile_with_params(&lib, &root, &model_path, EngineId::Strata, side, Some("Plain named"), Some(params.path()))
            .unwrap_or_else(|u| panic!("a named profile without its own PLE still ignores the broken default: {}", u.plain()));
        assert_eq!(plain, None);
    }
}


#[cfg(test)]
mod ple_step_b_desktop_tests {
    use super::*;
    use crate::real::library::{resolve_choice, resolve_choice_allowing_missing_last, resolve_listed_model_file_allowing_missing_last, ShardCheck};
    use plinth_engines::adapter::SideInputs;
    use plinth_core::fingerprint::{write_stamp, write_stamp_with};
    use plinth_core::msg::HasCode;
    use plinth_engines::adapter::EngineAdapter;
    use plinth_engines::modelmeta::{LaunchProfile, ModelStore};
    use plinth_engines::qwen4::PLE_TENSOR;
    use plinth_hub::gguf::builder::{GgufBuilder, V};
    use std::collections::BTreeMap;

    fn write(path: &Path, bytes: &[u8]) -> PathBuf {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
        path.to_path_buf()
    }

    fn split_main(path: &Path, total_tensors: Option<u32>, ple_meta: bool) -> PathBuf {
        let mut b = GgufBuilder::new()
            .kv("general.architecture", V::Str("qwen4exp".into()))
            .kv("qwen4exp.block_count", V::U32(41))
            .kv("split.no", V::U32(0))
            .kv("split.count", V::U32(2));
        if let Some(t) = total_tensors {
            b = b.kv("split.tensors.count", V::U32(t));
        }
        if ple_meta {
            b = b
                .kv("qwen4exp.embedding_length", V::U32(2048))
                .kv("qwen4exp.embedding_length_per_layer_input", V::U32(128))
                .kv("qwen4exp.ple.head_offsets", V::ArrU32(vec![0, 10, 20]))
                .kv("qwen4exp.ple.head_vocab_sizes", V::ArrU32(vec![10, 10, 10]));
        }
        let bytes = b.tensor("blk.0.attn_q.weight", &[4, 4], 0).build(64);
        write(path, &bytes)
    }

    fn split_part(path: &Path, no: u32, count: u32, tensors_count: u32, tensor: &str, ple_meta: bool) -> PathBuf {
        let mut b = GgufBuilder::new()
            .kv("general.architecture", V::Str("qwen4exp".into()))
            .kv("qwen4exp.block_count", V::U32(41))
            .kv("split.no", V::U32(no))
            .kv("split.count", V::U32(count))
            .kv("split.tensors.count", V::U32(tensors_count));
        if ple_meta {
            b = b
                .kv("qwen4exp.embedding_length", V::U32(2048))
                .kv("qwen4exp.embedding_length_per_layer_input", V::U32(128))
                .kv("qwen4exp.ple.head_offsets", V::ArrU32(vec![0, 10, 20]))
                .kv("qwen4exp.ple.head_vocab_sizes", V::ArrU32(vec![10, 10, 10]));
        }
        let bytes = b.tensor(tensor, &[4, 4], 0).build(64);
        write(path, &bytes)
    }

    fn ple_table(path: &Path, ne0: u64, split: Option<(u32, u32, u32)>, fill: u8) -> PathBuf {
        let mut b = GgufBuilder::new();
        if let Some((no, count, tensors)) = split {
            b = b.kv("split.no", V::U32(no)).kv("split.count", V::U32(count)).kv("split.tensors.count", V::U32(tensors));
        }
        let need = ((ne0 / 32 * 34 * 32) as usize).max(1);
        let mut bytes = b.tensor(PLE_TENSOR, &[ne0, 32], 8).build(need);
        if let Some(last) = bytes.last_mut() {
            *last ^= fill;
        }
        write(path, &bytes)
    }

    fn hw() -> HardwareFacts {
        let gpu = plinth_engines::GpuFacts {
            name: "RTX 5070 Ti".into(),
            vendor: plinth_engines::GpuVendor::Nvidia,
            vram_total_mib: 16_303,
            vram_free_mib: Some(16_000),
            compute_capability: Some((12, 0)),
            driver_version: Some("621.40".into()),
            uuid: None,
        };
        HardwareFacts { gpus: vec![gpu], ram_total_bytes: 32 << 30, ram_free_bytes: None }
    }

    fn strata_build(root: &Path) -> PathBuf {
        let build = root.join("engines/strata/0.1.74-cuda13");
        std::fs::create_dir_all(&build).unwrap();
        std::fs::write(build.join("strata-q4-lite.exe"), b"exe").unwrap();
        let ctl = root.parent().unwrap().join(format!("ctl-{}", root.file_name().unwrap().to_string_lossy()));
        std::fs::create_dir_all(ctl.join("tools")).unwrap();
        std::fs::create_dir_all(ctl.join("serve")).unwrap();
        for t in ["strata_tokenizer.py", "qwen4_split_gguf.py", "iq_pack.py", "make_profile.py"] {
            std::fs::write(ctl.join("tools").join(t), format!("# {t}")).unwrap();
        }
        std::fs::write(ctl.join("serve").join("server.py"), "# strata").unwrap();
        let py = root.parent().unwrap().join("python.exe");
        std::fs::write(&py, b"stub").unwrap();
        std::fs::write(
            build.join("engine.json"),
            json!({
                "engine": "strata", "version": "0.1.74", "backend": "cuda13", "commit": null, "mode": "downloaded", "server_exe": "strata-q4-lite.exe", "bin_dir": "",
                "components": { "python": py.to_string_lossy(), "control_dir": ctl.to_string_lossy() }, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(build.join("derived-identity.json"), json!({ "control_version": "strata-control 0.1.74" }).to_string()).unwrap();
        build
    }

    fn present_model(main: &Path) -> ModelFiles {
        let facts = plinth_engines::gguf::read_facts(main).unwrap();
        ModelFiles { name: "set".into(), shards: vec![main.to_path_buf()], total_bytes: std::fs::metadata(main).unwrap().len(), facts, companions: vec![] }
    }

    fn stamp_derived(root: &Path, main: &Path) {
        let lib = EngLibrary::new(root);
        let m = present_model(main);
        plinth_engines::qwen4::resolve_content(&lib, &m, &plinth_engines::NoProgress).unwrap();
        let a = StrataAdapter::new(lib.clone());
        let b = a.installed().into_iter().next().expect("the fake Strata build");
        let inputs = a.gguf_inputs_for(&b, Some(&m)).unwrap();
        let (dir, _) = a.gguf_status_for(&b, &m).unwrap();
        for f in ["trunk40.gguf", "expert-profile.bin", "pack/dense.bin", "pack/tokenizer/tokenizer.json"] {
            write(&dir.join(f), b"x");
        }
        let files: Vec<PathBuf> = ["trunk40.gguf", "expert-profile.bin", "pack/dense.bin", "pack/tokenizer/tokenizer.json"].map(PathBuf::from).to_vec();
        write_stamp(&dir, &inputs, &files).unwrap();
    }

    struct Fx {
        _t: tempfile::TempDir,
        root: PathBuf,
        lib: EngLibrary,
        main: PathBuf,
        model_id: String,
        ple: PathBuf,
        ple_id: String,
        ple_b: PathBuf,
        ple_b_id: String,
    }

    fn fixture(tag: &str) -> Fx {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        strata_build(&root);
        let main = split_main(&root.join("models/o/split/main/set-00001-of-00002.gguf"), Some(2), true);
        let ple = ple_table(&root.join("models/o/shared/main/Alt-PLE.gguf"), 128, Some((1, 2, 2)), 1 + tag.as_bytes()[0]);
        let ple_b = ple_table(&root.join("models/o/shared/main/Other-PLE.gguf"), 128, Some((1, 2, 2)), 9 + tag.as_bytes()[0]);
        Fx {
            _t: t,
            root: root.clone(),
            lib: EngLibrary::new(&root),
            main,
            model_id: "o/split/main/set-00001-of-00002.gguf".into(),
            ple,
            ple_id: "o/shared/main/Alt-PLE.gguf".into(),
            ple_b,
            ple_b_id: "o/shared/main/Other-PLE.gguf".into(),
        }
    }

    /// A default Strata plan/prepare with no active pointer leaves the build to the adapter so a model converted for an
    /// older installed build keeps using it; an explicit build or a valid active pointer still pins exactly, and a
    /// broken pointer is refused rather than treated as absent.
    #[test]
    fn strata_default_plan_and_prepare_reuse_the_ready_build_while_pins_stay_exact() {
        let fx = fixture("ready");
        ModelStore::new(&fx.lib).set_ple_gguf(&fx.model_id, Some(&fx.ple_id)).unwrap();
        stamp_derived(&fx.root, &fx.main);
        // A newer installed build exists, but its control identity has no converted files for this model.
        let old_dir = fx.root.join("engines/strata/0.1.74-cuda13");
        let new_dir = fx.root.join("engines/strata/0.1.75-cuda13");
        std::fs::create_dir_all(&new_dir).unwrap();
        std::fs::write(new_dir.join("strata-q4-lite.exe"), b"exe").unwrap();
        let mut record: Value = serde_json::from_slice(&std::fs::read(old_dir.join("engine.json")).unwrap()).unwrap();
        record["version"] = json!("0.1.75");
        std::fs::write(new_dir.join("engine.json"), record.to_string()).unwrap();
        std::fs::write(new_dir.join("derived-identity.json"), json!({ "control_version": "strata-control 0.1.75" }).to_string()).unwrap();
        assert_eq!(
            plinth_engines::engine_build::installed_builds(&fx.lib, EngineId::Strata).iter().map(|b| b.build.version.as_str()).collect::<Vec<_>>(),
            vec!["0.1.75", "0.1.74"],
            "the newer build is first in the installed list"
        );
        let app = Arc::new(App::for_test(&fx.root));

        // The engine estimate also leaves a default Strata build unpinned: it has no model yet to
        // pick the ready conversion, so it must not pin the newer build into the plan.
        let estimate = native_install_estimate_blocking(&app, &fx.root, EngineId::Strata, &hw(), None, None)
            .unwrap_or_else(|u| panic!("{}", u.plain()));
        assert_eq!(estimate["launch_ready"], true, "{estimate}");
        assert!(estimate["selected_build"].is_null(), "a default Strata estimate stays unpinned for the model-aware plan: {estimate}");

        // No explicit build and no active pointer: plan and readiness use the ready old build.
        let q = plan_blocking_for_model_with_build(&app, &fx.root, EngineId::Strata, &fx.main, Some(&fx.model_id), None, &hw(), None, &plinth_engines::NoProgress)
            .unwrap_or_else(|u| panic!("{}", u.plain()));
        assert_eq!(q.json["selected_build"]["version"], "0.1.74", "{}", q.json);
        assert!(!q.needs_prepare && q.big.write_bytes == 0, "the ready conversion needs no preparation: {}", q.json);
        let warnings = q.json["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(" ");
        assert!(warnings.contains("0.1.75") && warnings.contains("0.1.74"), "the fallback is explained: {warnings}");
        ready_or_explain_for_model_with_build(&app, &fx.root, EngineId::Strata, &fx.main, Some(&fx.model_id), None, &hw(), None)
            .unwrap_or_else(|u| panic!("the ready old build is usable without conversion: {}", u.plain()));

        // The default conversion path plans the same ready build and has no conversion to run.
        let model = present_model(&fx.main);
        resolve_model_for_approval_with_ple(&fx.root, &model, Some(&fx.ple), &plinth_engines::NoProgress)
            .unwrap_or_else(|u| panic!("{}", u.plain()));
        let q = plan_blocking_for_model_with_build(&app, &fx.root, EngineId::Strata, &fx.main, Some(&fx.model_id), None, &hw(), None, &plinth_engines::NoProgress)
            .unwrap_or_else(|u| panic!("{}", u.plain()));
        let approved = approved_inputs(&json!({ "q4": q.json.clone() })).expect("the plan carries its approval identity");
        let cap = approved_write_cap(&json!({ "confirm": { "write_bytes": q.big.write_bytes }, "q4": { "derived": { "written_bytes": 0 } } }));
        assert!(!prepare_step_for_model_with_build(&app, &fx.root, EngineId::Strata, &fx.main, Some(&fx.model_id), None, &hw(), &approved, cap, &plinth_engines::NoProgress)
            .unwrap_or_else(|e| panic!("the default prepare uses the ready build: {e}")));

        // An explicit choice still pins the newer build and plans its missing conversion.
        let newer = plinth_engines::BuildRef { engine: EngineId::Strata, version: "0.1.75".into(), backend: plinth_engines::Backend::Cuda13 };
        let explicit = plan_blocking_for_model_with_build(&app, &fx.root, EngineId::Strata, &fx.main, Some(&fx.model_id), Some(&newer), &hw(), None, &plinth_engines::NoProgress)
            .unwrap_or_else(|u| panic!("{}", u.plain()));
        assert_eq!(explicit.json["selected_build"]["version"], "0.1.75", "{}", explicit.json);
        assert!(explicit.needs_prepare, "an explicit new build plans its missing conversion: {}", explicit.json);
        let err = match ready_or_explain_for_model_with_build(&app, &fx.root, EngineId::Strata, &fx.main, Some(&fx.model_id), Some(&newer), &hw(), None) {
            Ok(_) => panic!("an explicit new build must require conversion"),
            Err(err) => err,
        };
        assert_eq!(err.coded.code, Code::QengNeedsConvert, "{}", err.plain());

        // A valid active pointer is still an exact pin, even while the older build has ready files.
        plinth_engines::active::write(&fx.lib, EngineId::Strata, "0.1.75-cuda13", Some("0.1.74-cuda13"), "strata ready fallback test").unwrap();
        let active = plan_blocking_for_model_with_build(&app, &fx.root, EngineId::Strata, &fx.main, Some(&fx.model_id), None, &hw(), None, &plinth_engines::NoProgress)
            .unwrap_or_else(|u| panic!("{}", u.plain()));
        assert_eq!(active.json["selected_build"]["version"], "0.1.75", "{}", active.json);
        assert!(active.needs_prepare, "the active build's conversion is not silently skipped: {}", active.json);
        let err = match ready_or_explain_for_model_with_build(&app, &fx.root, EngineId::Strata, &fx.main, Some(&fx.model_id), None, &hw(), None) {
            Ok(_) => panic!("the active new build must require conversion"),
            Err(err) => err,
        };
        assert_eq!(err.coded.code, Code::QengNeedsConvert, "{}", err.plain());

        // A broken active pointer is refused, never treated as an absent pointer that falls back to the old build.
        plinth_engines::active::write(&fx.lib, EngineId::Strata, "0.1.99-cuda13", None, "broken pointer").unwrap();
        let err = match plan_blocking_for_model_with_build(&app, &fx.root, EngineId::Strata, &fx.main, Some(&fx.model_id), None, &hw(), None, &plinth_engines::NoProgress) {
            Ok(_) => panic!("a broken active pointer must be refused"),
            Err(err) => err,
        };
        assert_eq!(err.coded.code, Code::NoBuild, "{}", err.plain());
    }

    #[test]
    fn strata_unpinned_plan_reuses_ready_conversion_on_another_compatible_backend() {
        let fx = fixture("mixed");
        ModelStore::new(&fx.lib).set_ple_gguf(&fx.model_id, Some(&fx.ple_id)).unwrap();
        // Move the build that owns the ready conversion to CUDA 12.
        let old = fx.root.join("engines/strata/0.1.74-cuda13");
        let old12 = fx.root.join("engines/strata/0.1.74-cuda12");
        std::fs::rename(&old, &old12).unwrap();
        let mut record: Value = serde_json::from_slice(&std::fs::read(old12.join("engine.json")).unwrap()).unwrap();
        record["backend"] = json!("cuda12");
        std::fs::write(old12.join("engine.json"), record.to_string()).unwrap();
        stamp_derived(&fx.root, &fx.main);

        // A newer CUDA 13 build is installed but has no conversion for this model.
        let new_dir = fx.root.join("engines/strata/0.1.75-cuda13");
        std::fs::create_dir_all(&new_dir).unwrap();
        std::fs::write(new_dir.join("strata-q4-lite.exe"), b"exe").unwrap();
        let mut record: Value = serde_json::from_slice(&std::fs::read(old12.join("engine.json")).unwrap()).unwrap();
        record["version"] = json!("0.1.75");
        record["backend"] = json!("cuda13");
        std::fs::write(new_dir.join("engine.json"), record.to_string()).unwrap();
        std::fs::write(new_dir.join("derived-identity.json"), json!({ "control_version": "strata-control 0.1.75" }).to_string()).unwrap();
        assert_eq!(
            plinth_engines::engine_build::installed_builds(&fx.lib, EngineId::Strata).iter().map(|b| (b.build.version.as_str(), b.build.backend)).collect::<Vec<_>>(),
            vec![("0.1.75", plinth_engines::Backend::Cuda13), ("0.1.74", plinth_engines::Backend::Cuda12)],
            "CUDA 13 is recommended and newest, while only CUDA 12 has a ready conversion"
        );
        let app = Arc::new(App::for_test(&fx.root));

        // No pin and no active pointer: the compatible CUDA 12 conversion is reused instead of planning a new CUDA 13 conversion.
        let q = plan_blocking_for_model_with_build(&app, &fx.root, EngineId::Strata, &fx.main, Some(&fx.model_id), None, &hw(), None, &plinth_engines::NoProgress)
            .unwrap_or_else(|u| panic!("{}", u.plain()));
        assert_eq!(q.json["selected_build"]["version"], "0.1.74", "{}", q.json);
        assert_eq!(q.json["selected_build"]["backend"], "cuda12", "{}", q.json);
        assert!(!q.needs_prepare && q.big.write_bytes == 0, "the ready CUDA 12 conversion needs no preparation: {}", q.json);
        let warnings = q.json["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(" ");
        assert!(warnings.contains("0.1.75") && warnings.contains("0.1.74"), "the cross-backend reuse is explained: {warnings}");
        ready_or_explain_for_model_with_build(&app, &fx.root, EngineId::Strata, &fx.main, Some(&fx.model_id), None, &hw(), None)
            .unwrap_or_else(|u| panic!("the ready CUDA 12 build is usable without conversion: {}", u.plain()));

        // An explicit newer CUDA 13 build still pins exactly and asks for its missing conversion.
        let newer = plinth_engines::BuildRef { engine: EngineId::Strata, version: "0.1.75".into(), backend: plinth_engines::Backend::Cuda13 };
        let explicit = plan_blocking_for_model_with_build(&app, &fx.root, EngineId::Strata, &fx.main, Some(&fx.model_id), Some(&newer), &hw(), None, &plinth_engines::NoProgress)
            .unwrap_or_else(|u| panic!("{}", u.plain()));
        assert_eq!(explicit.json["selected_build"]["backend"], "cuda13", "{}", explicit.json);
        assert!(explicit.needs_prepare, "an explicit CUDA 13 build plans its missing conversion: {}", explicit.json);
        let err = match ready_or_explain_for_model_with_build(&app, &fx.root, EngineId::Strata, &fx.main, Some(&fx.model_id), Some(&newer), &hw(), None) {
            Ok(_) => panic!("an explicit CUDA 13 build must require conversion"),
            Err(err) => err,
        };
        assert_eq!(err.coded.code, Code::QengNeedsConvert, "{}", err.plain());

        // An active pointer to the newer CUDA 13 build is also an exact pin and never falls back to the ready CUDA 12 files.
        plinth_engines::active::write(&fx.lib, EngineId::Strata, "0.1.75-cuda13", Some("0.1.74-cuda12"), "mixed backend active pin").unwrap();
        let active = plan_blocking_for_model_with_build(&app, &fx.root, EngineId::Strata, &fx.main, Some(&fx.model_id), None, &hw(), None, &plinth_engines::NoProgress)
            .unwrap_or_else(|u| panic!("{}", u.plain()));
        assert_eq!(active.json["selected_build"]["backend"], "cuda13", "{}", active.json);
        assert!(active.needs_prepare, "the active CUDA 13 build's conversion is not silently skipped: {}", active.json);
        let err = match ready_or_explain_for_model_with_build(&app, &fx.root, EngineId::Strata, &fx.main, Some(&fx.model_id), None, &hw(), None) {
            Ok(_) => panic!("the active CUDA 13 build must require conversion"),
            Err(err) => err,
        };
        assert_eq!(err.coded.code, Code::QengNeedsConvert, "{}", err.plain());
    }

    fn mixed_backend_fixture(tag: &str) -> Fx {
        let fx = fixture(tag);
        ModelStore::new(&fx.lib).set_ple_gguf(&fx.model_id, Some(&fx.ple_id)).unwrap();
        // Move the build that owns the ready conversion to CUDA 12.
        let old = fx.root.join("engines/strata/0.1.74-cuda13");
        let old12 = fx.root.join("engines/strata/0.1.74-cuda12");
        std::fs::rename(&old, &old12).unwrap();
        let mut record: Value = serde_json::from_slice(&std::fs::read(old12.join("engine.json")).unwrap()).unwrap();
        record["backend"] = json!("cuda12");
        std::fs::write(old12.join("engine.json"), record.to_string()).unwrap();
        stamp_derived(&fx.root, &fx.main);
        // A newer CUDA 13 build is installed but has no conversion for this model.
        let new_dir = fx.root.join("engines/strata/0.1.75-cuda13");
        std::fs::create_dir_all(&new_dir).unwrap();
        std::fs::write(new_dir.join("strata-q4-lite.exe"), b"exe").unwrap();
        let mut record: Value = serde_json::from_slice(&std::fs::read(old12.join("engine.json")).unwrap()).unwrap();
        record["version"] = json!("0.1.75");
        record["backend"] = json!("cuda13");
        std::fs::write(new_dir.join("engine.json"), record.to_string()).unwrap();
        std::fs::write(new_dir.join("derived-identity.json"), json!({ "control_version": "strata-control 0.1.75" }).to_string()).unwrap();
        fx
    }

    #[test]
    fn strata_unpinned_probe_failure_falls_back_to_healthy_recommended_build() {
        let fx = fixture("probe");
        ModelStore::new(&fx.lib).set_ple_gguf(&fx.model_id, Some(&fx.ple_id)).unwrap();
        // A newer build whose control/Python is missing fails any probe. The healthy CUDA 13 build is
        // still the recommended backend and must remain reachable through the normal hardware plan.
        let broken_dir = fx.root.join("engines/strata/0.1.75-cuda12");
        std::fs::create_dir_all(&broken_dir).unwrap();
        std::fs::write(broken_dir.join("strata-q4-lite.exe"), b"exe").unwrap();
        let mut record: Value = serde_json::from_slice(&std::fs::read(fx.root.join("engines/strata/0.1.74-cuda13/engine.json")).unwrap()).unwrap();
        record["version"] = json!("0.1.75");
        record["backend"] = json!("cuda12");
        record["components"]["python"] = json!(fx.root.join("missing-python.exe").to_string_lossy());
        record["components"]["control_dir"] = json!(fx.root.join("missing-control").to_string_lossy());
        std::fs::write(broken_dir.join("engine.json"), record.to_string()).unwrap();
        assert_eq!(
            plinth_engines::engine_build::installed_builds(&fx.lib, EngineId::Strata).iter().map(|b| (b.build.version.as_str(), b.build.backend)).collect::<Vec<_>>(),
            vec![("0.1.75", plinth_engines::Backend::Cuda12), ("0.1.74", plinth_engines::Backend::Cuda13)],
            "the broken newer build is first in the probe order"
        );
        let app = Arc::new(App::for_test(&fx.root));
        let q = plan_blocking_for_model_with_build(&app, &fx.root, EngineId::Strata, &fx.main, Some(&fx.model_id), None, &hw(), None, &plinth_engines::NoProgress)
            .unwrap_or_else(|u| panic!("a broken first build must not block the healthy recommended build: {}", u.plain()));
        assert_eq!(q.json["selected_build"]["version"], "0.1.74", "{}", q.json);
        assert_eq!(q.json["selected_build"]["backend"], "cuda13", "{}", q.json);
    }

    #[test]
    fn strata_unpinned_reuse_respects_selected_device_scope() {
        let fx = mixed_backend_fixture("scope");
        let adapter = StrataAdapter::new(fx.lib.clone());
        let model = present_model(&fx.main);
        let opts = LaunchOptions { ple_gguf: Some(fx.ple.clone()), ..Default::default() };
        // Auto on the NVIDIA host still reuses the ready CUDA 12 conversion.
        let auto = adapter.plan_for_hardware(&model, &opts, &hw()).unwrap_or_else(|e| panic!("auto plan: {e}"));
        assert_eq!((auto.build.build.version.as_str(), auto.build.build.backend), ("0.1.74", plinth_engines::Backend::Cuda12), "{auto:?}");
        assert!(auto.derived.as_ref().is_none_or(|d| d.state == "ready"), "the ready conversion is reused: {auto:?}");

        let intel = plinth_engines::GpuFacts {
            name: "Intel Arc integrated".into(),
            vendor: plinth_engines::GpuVendor::Intel,
            vram_total_mib: 8_192,
            vram_free_mib: Some(8_000),
            compute_capability: None,
            driver_version: None,
            uuid: None,
        };
        let mut facts = hw();
        facts.gpus.push(intel);
        // Selecting only the Intel card excludes the NVIDIA GPU that owns the ready conversion.
        let mut selected_intel = opts.clone();
        selected_intel.tuning.devices = Some(plinth_engines::hardware::Devices::Cards(vec![1]));
        let excluded = adapter.plan_for_hardware(&model, &selected_intel, &facts).unwrap_or_else(|e| panic!("selected Intel plan: {e}"));
        assert_eq!((excluded.build.build.version.as_str(), excluded.build.build.backend), ("0.1.75", plinth_engines::Backend::Cuda13), "an excluded GPU's conversion must not win: {excluded:?}");
        assert!(!excluded.derived.as_ref().is_some_and(|d| d.state == "ready"), "the excluded CUDA 12 conversion is not marked ready: {excluded:?}");

        // CPU-only requests likewise do not pick a GPU conversion just because the GPU exists.
        for cpu_only in [
            LaunchOptions { force_cpu: true, ..opts.clone() },
            LaunchOptions { tuning: plinth_engines::types::Tuning { devices: Some(plinth_engines::hardware::Devices::Cpu), ..Default::default() }, ..opts.clone() },
        ] {
            let cpu = adapter.plan_for_hardware(&model, &cpu_only, &facts).unwrap_or_else(|e| panic!("CPU-only plan: {e}"));
            assert_eq!(cpu.build.build.backend, plinth_engines::Backend::Cuda13, "a CPU-only request must not reuse an excluded GPU conversion: {cpu:?}");
        }

        // Naming the NVIDIA card explicitly keeps the ready CUDA 12 reuse.
        let mut selected_nvidia = opts;
        selected_nvidia.tuning.devices = Some(plinth_engines::hardware::Devices::Cards(vec![0]));
        let nvidia = adapter.plan_for_hardware(&model, &selected_nvidia, &facts).unwrap_or_else(|e| panic!("selected NVIDIA plan: {e}"));
        assert_eq!((nvidia.build.build.version.as_str(), nvidia.build.build.backend), ("0.1.74", plinth_engines::Backend::Cuda12), "{nvidia:?}");
        assert!(nvidia.derived.as_ref().is_none_or(|d| d.state == "ready"), "the selected GPU's ready conversion is reused: {nvidia:?}");
    }

    #[test]
    fn a_proven_missing_last_ple_shard_is_planned_prepared_read_back_and_started_by_strata() {
        let fx = fixture("a");
        let side = plinth_engines::adapter::SideInputs::for_engine(EngineId::Strata);
        ModelStore::new(&fx.lib).set_ple_gguf(&fx.model_id, Some(&fx.ple_id)).unwrap();
        let meta = ModelStore::new(&fx.lib).get(&fx.model_id).unwrap();
        assert_eq!(meta.ple_gguf.as_deref(), Some(fx.ple_id.as_str()));
        let opts = ple_options(&fx.lib, &fx.root, &fx.main, side).unwrap();
        assert_eq!(opts.ple_gguf.as_deref(), Some(fx.ple.as_path()), "the saved choice resolves only after the headers prove it");

        let app = Arc::new(App::for_test(&fx.root));
        let q = plan_blocking(&app, &fx.root, EngineId::Strata, &fx.main, &hw(), None, &plinth_engines::NoProgress)
            .unwrap_or_else(|u| panic!("a proven missing last PLE piece plans: {}", u.plain()));
        let steps = q.json["steps_detail"].as_array().unwrap().iter().map(|s| s.as_str().unwrap_or_default()).collect::<Vec<_>>().join("\n");
        assert!(steps.contains("Alt-PLE.gguf") && steps.contains("--ple-gguf"), "the plan names the explicit table: {steps}");
        assert!(!q.json["inputs"]["hashed"].as_bool().unwrap_or(true), "the plan is a preview before the one read");
        let model = present_model(&fx.main);
        resolve_model_for_approval_with_ple(&fx.root, &model, Some(&fx.ple), &plinth_engines::NoProgress)
            .unwrap_or_else(|u| panic!("the selected PLE table can be read for approval: {}", u.plain()));
        let q = plan_blocking(&app, &fx.root, EngineId::Strata, &fx.main, &hw(), None, &plinth_engines::NoProgress)
            .unwrap_or_else(|u| panic!("{}", u.plain()));
        let approved = check_approvable(&json!({ "q4": q.json.clone() }), "set").unwrap_or_else(|u| panic!("{}", u.plain()));
        assert!(approved.approvable());
        hold_to_approved_for_engine(&fx.root, &fx.main, EngineId::Strata, Some(&approved)).unwrap_or_else(|u| panic!("{}", u.plain()));
        hold_to_approved_with_ple(&fx.root, &fx.main, Some(&fx.ple), Some(&approved)).unwrap_or_else(|u| panic!("{}", u.plain()));

        stamp_derived(&fx.root, &fx.main);
        let q = plan_blocking(&app, &fx.root, EngineId::Strata, &fx.main, &hw(), None, &plinth_engines::NoProgress)
            .unwrap_or_else(|u| panic!("{}", u.plain()));
        assert_eq!(approved_inputs(&json!({ "q4": q.json.clone() })).unwrap(), approved, "the prepared plan still names the same files");
        let cap = approved_write_cap(&json!({ "confirm": { "write_bytes": 0 }, "q4": { "derived": { "written_bytes": 0 } } }));
        assert!(!prepare_step(&app, &fx.root, EngineId::Strata, &fx.main, &hw(), &approved, cap, &plinth_engines::NoProgress)
            .unwrap_or_else(|e| panic!("the approved reuse prepares: {e}")));
        ready_or_explain(&app, &fx.root, EngineId::Strata, &fx.main, &hw()).unwrap_or_else(|u| panic!("{}", u.plain()));

        let mut bytes = std::fs::read(&fx.ple).unwrap();
        *bytes.last_mut().unwrap() ^= 0x55;
        std::fs::write(&fx.ple, &bytes).unwrap();
        std::fs::File::options().write(true).open(&fx.ple).unwrap().set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(30)).unwrap();
        let e = hold_to_approved_for_engine(&fx.root, &fx.main, EngineId::Strata, Some(&approved)).unwrap_err();
        assert_eq!(e.coded.code, Code::PlanInputChanged, "{}", e.plain());
        let e = hold_to_approved_with_ple(&fx.root, &fx.main, Some(&fx.ple), Some(&approved)).unwrap_err();
        assert_eq!(e.coded.code, Code::PlanInputChanged, "{}", e.plain());
        let e = prepare_step(&app, &fx.root, EngineId::Strata, &fx.main, &hw(), &approved, cap, &plinth_engines::NoProgress).unwrap_err();
        assert_eq!(e.coded().code, Code::PlanInputChanged, "{e}");

        ple_table(&fx.root.join("models/o/shared/main/Wrong-Shape.gguf"), 64, Some((1, 2, 2)), 4);
        let e = ModelStore::new(&fx.lib).set_ple_gguf(&fx.model_id, Some("o/shared/main/Wrong-Shape.gguf")).unwrap_err();
        assert_eq!(e.code, "strata_no_ple_source", "{e:?}");
    }

    #[test]
    fn explicit_reselection_invalidates_the_old_approval_and_clearing_restores_the_missing_shard_refusal() {
        let fx = fixture("b");
        let side = plinth_engines::adapter::SideInputs::for_engine(EngineId::Strata);
        ModelStore::new(&fx.lib).set_ple_gguf(&fx.model_id, Some(&fx.ple_id)).unwrap();
        let model = present_model(&fx.main);
        resolve_model_for_approval_with_ple(&fx.root, &model, Some(&fx.ple), &plinth_engines::NoProgress).unwrap();
        let app = Arc::new(App::for_test(&fx.root));
        let q = plan_blocking(&app, &fx.root, EngineId::Strata, &fx.main, &hw(), None, &plinth_engines::NoProgress)
            .unwrap_or_else(|u| panic!("{}", u.plain()));
        let approved = check_approvable(&json!({ "q4": q.json.clone() }), "set").unwrap();

        ModelStore::new(&fx.lib).set_ple_gguf(&fx.model_id, Some(&fx.ple_b_id)).unwrap();
        let e = hold_to_approved_for_engine(&fx.root, &fx.main, EngineId::Strata, Some(&approved)).unwrap_err();
        assert_eq!(e.coded.code, Code::PlanInputChanged, "{}", e.plain());
        let q2 = plan_blocking(&app, &fx.root, EngineId::Strata, &fx.main, &hw(), None, &plinth_engines::NoProgress)
            .unwrap_or_else(|u| panic!("{}", u.plain()));
        assert_ne!(approved_inputs(&json!({ "q4": q2.json.clone() })).unwrap(), approved);
        let opts = ple_options(&fx.lib, &fx.root, &fx.main, side).unwrap();
        assert_eq!(opts.ple_gguf.as_deref(), Some(fx.ple_b.as_path()));

        ModelStore::new(&fx.lib).set_ple_gguf(&fx.model_id, None).unwrap();
        let e = plan_blocking(&app, &fx.root, EngineId::Strata, &fx.main, &hw(), None, &plinth_engines::NoProgress).err().unwrap_or_else(|| panic!("expected a refusal"));
        assert_eq!(e.coded.code, Code::ShardMissing, "{}", e.plain());
        assert_eq!(e.coded.params.get("ple_reason").and_then(|v| v.as_str()).unwrap_or(""), "", "the plain missing-shard refusal has no pairing reason: {:?}", e.coded.params);
    }

    #[test]
    fn a_named_strata_profile_and_a_plain_launch_both_open_the_proven_missing_last_piece_for_strata_only() {
        let fx = fixture("c");
        let side = plinth_engines::adapter::SideInputs::for_engine(EngineId::Strata);
        let store = ModelStore::new(&fx.lib);
        let mut named = LaunchProfile::new("Named Strata");
        named.engine = EngineId::Strata;
        named.ple_gguf = Some(fx.ple_b_id.clone());
        store.save_profile(&fx.model_id, named).unwrap();
        stamp_derived(&fx.root, &fx.main);
        let app = Arc::new(App::for_test(&fx.root));

        // A named profile resolves and starts with its own explicit table (the model-level setting is unset here).
        let opts = ple_options_for_profile(&fx.lib, &fx.root, &fx.main, side, Some("Named Strata")).unwrap();
        assert_eq!(opts.ple_gguf.as_deref(), Some(fx.ple_b.as_path()));
        ready_or_explain_for_profile(&app, &fx.root, EngineId::Strata, &fx.main, &hw(), Some("Named Strata"))
            .unwrap_or_else(|u| panic!("the named profile starts on the proven table: {}", u.plain()));

        // The ordinary launch with the model's saved choice reaches readiness too.
        store.set_ple_gguf(&fx.model_id, Some(&fx.ple_id)).unwrap();
        ready_or_explain(&app, &fx.root, EngineId::Strata, &fx.main, &hw())
            .unwrap_or_else(|u| panic!("the ordinary launch starts on the saved proven table: {}", u.plain()));

        let e = plan_blocking(&app, &fx.root, EngineId::Polystrata, &fx.main, &hw(), None, &plinth_engines::NoProgress).err().unwrap_or_else(|| panic!("expected a refusal"));
        assert_eq!(e.coded.code, Code::ShardMissing, "{}", e.plain());
    }

    fn poly_build(root: &Path) -> PathBuf {
        let build = root.join("engines/polystrata/0.1.66-cuda13");
        std::fs::create_dir_all(&build).unwrap();
        std::fs::write(build.join("strata-poly.exe"), b"exe").unwrap();
        let tag = root.file_name().unwrap().to_string_lossy().into_owned();
        let ctl = root.parent().unwrap().join(format!("ctl-poly-{tag}"));
        std::fs::create_dir_all(ctl.join("tools")).unwrap();
        std::fs::create_dir_all(ctl.join("serve")).unwrap();
        std::fs::write(ctl.join("tools/strata_tokenizer.py"), b"# tok").unwrap();
        std::fs::write(ctl.join("serve/server.py"), b"# srv").unwrap();
        let py = root.parent().unwrap().join(format!("py-poly-{tag}.exe"));
        std::fs::write(&py, b"stub").unwrap();
        std::fs::write(
            build.join("engine.json"),
            json!({
                "engine": "polystrata", "version": "0.1.66", "backend": "cuda13", "commit": null, "mode": "downloaded",
                "server_exe": "strata-poly.exe", "bin_dir": "",
                "components": { "python": py.to_string_lossy(), "control_dir": ctl.to_string_lossy() },
                "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(build.join("derived-identity.json"), json!({ "control_version": "strata-control 0.1.74" }).to_string()).unwrap();
        build
    }

    fn basalt_build(root: &Path) -> PathBuf {
        let build = root.join("engines/basalt/v0.7.4-cuda13");
        std::fs::create_dir_all(build.join("src/bin")).unwrap();
        std::fs::write(build.join("src/bin/basalt.exe"), b"exe").unwrap();
        std::fs::create_dir_all(build.join("tools")).unwrap();
        std::fs::write(build.join("tools/model_file.py"), "VERSION = 2\n").unwrap();
        let conv = build.join("converter");
        for f in plinth_engines::basalt::CONVERTER_FILES {
            let p = conv.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, format!("# {f}")).unwrap();
        }
        let tag = root.file_name().unwrap().to_string_lossy().into_owned();
        let py = root.parent().unwrap().join(format!("py-basalt-{tag}.exe"));
        std::fs::write(&py, b"stub").unwrap();
        std::fs::write(
            build.join("engine.json"),
            json!({
                "engine": "basalt", "version": "v0.7.4", "backend": "cuda13", "commit": null, "mode": "downloaded",
                "server_exe": "src/bin/basalt.exe", "bin_dir": "src/bin",
                "components": { "converter_dir": conv.to_string_lossy(), "python": py.to_string_lossy() },
                "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
            })
            .to_string(),
        )
        .unwrap();
        build
    }

    fn complete_qwen4(path: &Path, with_ple: bool) -> PathBuf {
        let mut b = GgufBuilder::new()
            .kv("general.architecture", V::Str("qwen4exp".into()))
            .kv("qwen4exp.block_count", V::U32(41))
            .kv("qwen4exp.embedding_length", V::U32(2048))
            .kv("qwen4exp.embedding_length_per_layer_input", V::U32(128))
            .kv("qwen4exp.ple.head_offsets", V::ArrU32(vec![0, 10, 20]))
            .kv("qwen4exp.ple.head_vocab_sizes", V::ArrU32(vec![10, 10, 10]))
            .tensor("blk.0.attn_q.weight", &[4, 4], 0);
        if with_ple {
            b = b.tensor(PLE_TENSOR, &[128, 32], 8);
        }
        let bytes = b.build(if with_ple { 8192 } else { 256 });
        write(path, &bytes)
    }

    fn stamp_poly_tokenizer(root: &Path, model: &ModelFiles) {
        let lib = EngLibrary::new(root);
        plinth_engines::qwen4::resolve_content(&lib, model, &plinth_engines::NoProgress).unwrap();
        let a = PolyStrataAdapter::new(lib.clone());
        let b = a.installed().into_iter().next().expect("the fake PolyStrata build");
        let inputs = a.tokenizer_inputs_for(&b, Some(model)).unwrap();
        let (dir, _) = a.tokenizer_status_for(&b, model).unwrap();
        write(&dir.join("tokenizer/tokenizer.json"), b"{}");
        write_stamp(&dir, &inputs, &[PathBuf::from("tokenizer/tokenizer.json")]).unwrap();
    }

    fn stamp_basalt_pack(root: &Path, model: &ModelFiles) {
        let lib = EngLibrary::new(root);
        plinth_engines::qwen4::resolve_content(&lib, model, &plinth_engines::NoProgress).unwrap();
        let a = BasaltAdapter::new(lib.clone());
        let b = a.installed().into_iter().next().expect("the fake Basalt build");
        let inputs = a.pack_inputs_for(&b, model, None).unwrap();
        let (dir, _) = a.pack_status_for(&b, model, None).unwrap();
        write(&dir.join(plinth_engines::basalt::PACK_NAME), b"pack");
        write_stamp_with(
            &dir,
            &inputs,
            &[PathBuf::from(plinth_engines::basalt::PACK_NAME)],
            BTreeMap::from([(plinth_engines::convert::VERIFY_RULE_KEY.to_string(), plinth_engines::basalt::verify_rule_id())]),
        )
        .unwrap();
    }

    #[test]
    fn complete_qwen4_on_non_strata_engines_prepares_and_starts_with_the_ordinary_identity_with_and_without_ple() {
        let _e = super::budget_env::BudgetEnv::unset();
        for with_ple in [true, false] {
            for engine in [EngineId::Polystrata, EngineId::Basalt] {
                let t = tempfile::tempdir().unwrap();
                let root = t.path().join("lib");
                if engine == EngineId::Polystrata {
                    poly_build(&root);
                } else {
                    basalt_build(&root);
                }
                let model = complete_qwen4(&root.join("models/o/complete/main/Qwen4.gguf"), with_ple);
                let lib = EngLibrary::new(&root);
                let m = ModelFiles::from_gguf(&model).unwrap();
                resolve_model_for_approval(&root, &m, &plinth_engines::NoProgress).unwrap();
                let ordinary = identity_now(&lib, &m).unwrap();
                assert!(ordinary.approvable());
                assert_eq!(ordinary, plinth_engines::qwen4::input_identity(&lib, &m));
                if with_ple {
                    let ple_aware = identity_now_with_ple(&lib, &m, None).unwrap();
                    assert_ne!(ple_aware, ordinary, "Strata's PLE-aware identity differs when the table is inside the shard");
                    // The engine-specific dispatch still holds Strata to the PLE-aware identity, not the ordinary one.
                    let e = hold_to_approved_for_start(&root, &model, EngineId::Strata, None, Some(&ordinary)).unwrap_err();
                    assert_eq!(e.coded.code, Code::PlanInputChanged, "{}", e.plain());
                    hold_to_approved_for_start(&root, &model, EngineId::Strata, None, Some(&ple_aware))
                        .unwrap_or_else(|u| panic!("Strata keeps the PLE-aware identity: {}", u.plain()));
                } else {
                    let e = identity_now_with_ple(&lib, &m, None).unwrap_err();
                    assert_eq!(e.coded.code, Code::StrataNoPleSource, "{engine:?}: {}", e.plain());
                }
                let app = Arc::new(App::for_test(&root));
                let q = plan_blocking(&app, &root, engine, &model, &hw(), None, &plinth_engines::NoProgress)
                    .unwrap_or_else(|u| panic!("{engine:?} with_ple={with_ple} plans: {}", u.plain()));
                // A Basalt GGUF conversion additionally fixes its resolved vision choice (none here).
                let expected_identity = if engine == EngineId::Basalt {
                    identity_now_for_engine(&lib, &m, engine, None).unwrap()
                } else {
                    ordinary.clone()
                };
                assert_eq!(approved_inputs(&json!({ "q4": q.json.clone() })).unwrap(), expected_identity, "{engine:?} with_ple={with_ple}: {}", q.json);
                assert!(q.json["ple_table"].is_null(), "{engine:?} with_ple={with_ple} must not resolve a Strata PLE table");
                let approved = check_approvable(&json!({ "q4": q.json.clone() }), "Qwen4").unwrap_or_else(|u| panic!("{engine:?}: {}", u.plain()));
                hold_to_approved_for_engine(&root, &model, engine, Some(&approved))
                    .unwrap_or_else(|u| panic!("{engine:?} with_ple={with_ple} held: {}", u.plain()));
                hold_to_approved_for_start(&root, &model, engine, None, Some(&approved))
                    .unwrap_or_else(|u| panic!("{engine:?} with_ple={with_ple} start approval: {}", u.plain()));
                match engine {
                    EngineId::Polystrata => stamp_poly_tokenizer(&root, &m),
                    EngineId::Basalt => stamp_basalt_pack(&root, &m),
                    _ => unreachable!(),
                }
                let q2 = plan_blocking(&app, &root, engine, &model, &hw(), None, &plinth_engines::NoProgress)
                    .unwrap_or_else(|u| panic!("{engine:?} with_ple={with_ple} after stamp: {}", u.plain()));
                assert_eq!(approved_inputs(&json!({ "q4": q2.json.clone() })).unwrap(), approved, "{engine:?} with_ple={with_ple} keeps the same identity after preparing");
                let cap = approved_write_cap(&json!({ "confirm": { "write_bytes": 0 }, "q4": { "derived": { "written_bytes": 0 } } }));
                assert!(!prepare_step(&app, &root, engine, &model, &hw(), &approved, cap, &plinth_engines::NoProgress)
                    .unwrap_or_else(|e| panic!("{engine:?} with_ple={with_ple} prepare: {e}")));
                // Replacing the complete model after approval is still refused for every engine.
                let before = std::fs::read(&model).unwrap();
                let mut changed = before.clone();
                *changed.last_mut().unwrap() ^= 0x55;
                std::fs::write(&model, &changed).unwrap();
                std::fs::File::options().write(true).open(&model).unwrap().set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(30)).unwrap();
                let e = hold_to_approved_for_start(&root, &model, engine, None, Some(&approved)).unwrap_err();
                assert_eq!(e.coded.code, Code::PlanInputChanged, "{engine:?} with_ple={with_ple}: {}", e.plain());
                let e = hold_to_approved_for_engine(&root, &model, engine, Some(&approved)).unwrap_err();
                assert_eq!(e.coded.code, Code::PlanInputChanged, "{engine:?} with_ple={with_ple}: {}", e.plain());
            }
        }
    }

    #[test]
    fn missing_split_metadata_or_a_conflicting_ple_split_keeps_the_original_refusal_in_the_desktop_plan() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        strata_build(&root);
        let app = Arc::new(App::for_test(&root));
        ple_table(&root.join("models/o/shared/main/Alt-PLE.gguf"), 128, Some((1, 2, 2)), 3);
        let main = split_main(&root.join("models/o/nocount/main/set-00001-of-00002.gguf"), None, true);
        write(&root.join("models/o/nocount/main/plinth.model.json"), json!({"schema": 1, "models": {"set-00001-of-00002.gguf": {"ple_gguf": "o/shared/main/Alt-PLE.gguf"}}}).to_string().as_bytes());
        let e = plan_blocking(&app, &root, EngineId::Strata, &main, &hw(), None, &plinth_engines::NoProgress).err().unwrap_or_else(|| panic!("expected a refusal"));
        assert_eq!(e.coded.code, Code::ShardMissing, "{}", e.plain());
        assert_eq!(e.coded.params["ple_reason"], "split_proof", "{}", e.plain());

        let main = split_main(&root.join("models/o/conflict/main/set-00001-of-00002.gguf"), Some(2), true);
        ple_table(&root.join("models/o/shared/main/Engram.gguf"), 128, Some((0, 1, 882)), 3);
        write(&root.join("models/o/conflict/main/plinth.model.json"), json!({"schema": 1, "models": {"set-00001-of-00002.gguf": {"ple_gguf": "o/shared/main/Engram.gguf"}}}).to_string().as_bytes());
        let e = plan_blocking(&app, &root, EngineId::Strata, &main, &hw(), None, &plinth_engines::NoProgress).err().unwrap_or_else(|| panic!("expected a refusal"));
        assert_eq!(e.coded.code, Code::ShardMissing, "{}", e.plain());
        assert_eq!(e.coded.params["ple_reason"], "table_split", "{}", e.plain());
    }

    struct CrossVolume;
    impl plinth_core::cas::Linker for CrossVolume {
        fn hard_link(&self, _: &Path, _: &Path) -> std::io::Result<()> {
            #[cfg(windows)]
            let code = 17;
            #[cfg(not(windows))]
            let code = 18;
            Err(std::io::Error::from_raw_os_error(code))
        }
    }

    struct MixedPleFx {
        _t: tempfile::TempDir,
        root: PathBuf,
        repo: String,
        model_id: String,
        source_first: PathBuf,
        source_second: PathBuf,
        ple: PathBuf,
        ple_id: String,
    }

    fn mixed_ple_fixture(tag: &str) -> MixedPleFx {
        const FIRST: &str = "set-00001-of-00003.gguf";
        const SECOND: &str = "set-00002-of-00003.gguf";
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        strata_build(&root);
        let src = t.path().join("elsewhere").join(format!("MixedSplit-{tag}"));
        split_part(&src.join(FIRST), 0, 3, 3, "blk.0.attn_q.weight", true);
        split_part(&src.join(SECOND), 1, 3, 3, "blk.1.attn_q.weight", true);
        let lib = plinth_runtime::Library::open(&root).unwrap();
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let original = lib.import_folder_with(cas, &src, &plinth_runtime::progress::NullSink).unwrap();
        std::fs::copy(src.join(FIRST), original.model_dir.join(FIRST)).unwrap();
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let mixed = lib.import_folder_with(cas, &src, &plinth_runtime::progress::NullSink).unwrap();
        let ple_id = "o/shared/main/Alt-PLE.gguf".to_string();
        let ple = ple_table(&root.join("models").join(&ple_id), 128, Some((2, 3, 3)), 7 + tag.as_bytes()[0]);
        let model_id = format!("{}/imported/{FIRST}", mixed.manifest_id);
        write(
            &mixed.model_dir.join(plinth_engines::modelmeta::FILE_NAME),
            serde_json::to_vec(&json!({"schema": 1, "models": {FIRST: {"ple_gguf": ple_id}}})).unwrap().as_slice(),
        );
        assert_eq!(std::fs::read(mixed.model_dir.join(FIRST)).unwrap(), std::fs::read(src.join(FIRST)).unwrap());
        MixedPleFx {
            source_first: src.join(FIRST),
            source_second: src.join(SECOND),
            repo: mixed.manifest_id,
            model_id,
            ple,
            ple_id,
            root,
            _t: t,
        }
    }

    fn plan_handle(app: Arc<App>) -> tauri::AppHandle {
        let tauri_app = tauri::Builder::default().any_thread().manage(app)
            .build(tauri::generate_context!()).expect("an isolated Tauri handle");
        tauri_app.handle().clone()
    }

    #[tokio::test]
    async fn public_plan_and_approval_recover_a_mixed_imports_valid_ple_last_shard() {
        const FIRST: &str = "set-00001-of-00003.gguf";
        let fx = mixed_ple_fixture("a");
        let app = Arc::new(App::for_test(&fx._t.path().join("app")));
        app.settings.lock().unwrap().active_library = Some(fx.root.clone());
        let h = plan_handle(app.clone());
        let req = crate::real::prepare::PlanReq {
            repo: fx.repo.clone(), file: Some(FIRST.into()), engine: Some("strata".into()),
            library_root: Some(fx.root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id: Some(fx.model_id.clone()),
            download_projector: false,
        };
        let pj = crate::real::prepare::plan(&app, &h, req).await.expect("the public Prepare entrypoint accepts the proven PLE last piece");
        assert_eq!(pj["library_id"], json!(fx.model_id), "{pj}");
        assert_eq!(pj["source_exact_row"], json!(true), "{pj}");
        assert_eq!(std::fs::canonicalize(pj["q4"]["ple_table"].as_str().unwrap_or_default()).ok(), fx.ple.canonicalize().ok(), "{pj}");
        let steps = pj["q4"]["steps_detail"].as_array().unwrap().iter().map(|s| s.as_str().unwrap_or_default()).collect::<Vec<_>>().join("\n");
        assert!(steps.contains("Alt-PLE.gguf") && steps.contains("--ple-gguf"), "the plan names the proven table: {steps}");
        let plan = app.plans.lock().unwrap().get(pj["id"].as_str().unwrap()).cloned().expect("stored plan");
        assert_eq!(plan.revision, "imported");
        assert_eq!(plan.file_label, FIRST);

        // Start resolves the same exact row and the coherent source alias, then holds it to the approved identity.
        let started = resolve_choice_allowing_missing_last(&fx.root, &fx.repo, None, FIRST, Some(&fx.model_id)).1
            .expect("Start accepts the proven missing last piece when Strata resolves the row");
        assert_eq!(started, fx.source_first);
        assert_eq!(resolve_choice(&fx.root, &fx.repo, None, FIRST, Some(&fx.model_id)).1, None, "the ordinary strict resolver still refuses an incomplete mixed split");
        let opts = ple_options_with_model(&EngLibrary::new(&fx.root), &fx.root, &started, Some(&fx.model_id), SideInputs::for_engine(EngineId::Strata)).unwrap();
        assert_eq!(opts.ple_gguf.as_deref(), Some(fx.ple.as_path()));
        let opened = model_files_for_launch(&started, EngineId::Strata, opts.ple_gguf.as_deref()).unwrap();
        assert_eq!(opened.shards, vec![fx.source_first.clone(), fx.source_second.clone()], "the present shards open with the table standing in for the last piece");
        let approved = approved_inputs(&pj).expect("approved input identity");
        assert!(approved.approvable());
        hold_to_approved_for_model(&fx.root, &started, EngineId::Strata, Some(&fx.model_id), Some(&approved))
            .unwrap_or_else(|u| panic!("Start keeps the approved mixed PLE identity: {}", u.plain()));

        // The PLE table is bound into the approval: replacing it invalidates the old approval.
        let ple_bytes = std::fs::read(&fx.ple).unwrap();
        let mut changed = ple_bytes.clone();
        *changed.last_mut().unwrap() ^= 0x55;
        write(&fx.ple, &changed);
        let e = hold_to_approved_for_model(&fx.root, &started, EngineId::Strata, Some(&fx.model_id), Some(&approved)).unwrap_err();
        assert_eq!(e.coded.code, Code::PlanInputChanged, "{}", e.plain());
        write(&fx.ple, &ple_bytes);
        // A present source shard is bound too, and tampering it is refused before Start opens it.
        let second_bytes = std::fs::read(&fx.source_second).unwrap();
        let mut changed = second_bytes.clone();
        *changed.last_mut().unwrap() ^= 0x55;
        write(&fx.source_second, &changed);
        let e = hold_to_approved_for_model(&fx.root, &started, EngineId::Strata, Some(&fx.model_id), Some(&approved)).unwrap_err();
        assert_eq!(e.coded.code, Code::PlanInputChanged, "{}", e.plain());
        assert_eq!(resolve_choice_allowing_missing_last(&fx.root, &fx.repo, None, FIRST, Some(&fx.model_id)).1, None, "a tampered present shard refuses the mixed source set");
    }

    #[tokio::test]
    async fn public_plan_keeps_ordinary_missing_and_invalid_ple_refusals_for_a_mixed_split() {
        const FIRST: &str = "set-00001-of-00003.gguf";
        let fx = mixed_ple_fixture("b");
        let app = Arc::new(App::for_test(&fx._t.path().join("app")));
        app.settings.lock().unwrap().active_library = Some(fx.root.clone());
        let h = plan_handle(app.clone());
        let req = || crate::real::prepare::PlanReq {
            repo: fx.repo.clone(), file: Some(FIRST.into()), engine: Some("strata".into()),
            library_root: Some(fx.root.to_string_lossy().into_owned()), revision: None,
            smart_source_commit: None, source: None, library_id: Some(fx.model_id.clone()),
            download_projector: false,
        };

        // No explicit table keeps the original missing-shard refusal.
        let meta = fx.root.join("models").join(&fx.repo).join("imported").join(plinth_engines::modelmeta::FILE_NAME);
        write(&meta, serde_json::to_vec(&json!({"schema": 1, "models": {}})).unwrap().as_slice());
        let err = crate::real::prepare::plan(&app, &h, req()).await.expect_err("ordinary missing last piece without PLE is refused");
        assert!(err.contains("shard_missing"), "the refusal keeps the missing-shard code: {err}");

        // A table with the wrong split counter is refused by the #356 proof, not silently used.
        let wrong_id = "o/shared/main/Wrong-Split.gguf";
        ple_table(&fx.root.join("models").join(wrong_id), 128, Some((1, 3, 3)), 3);
        write(&meta, serde_json::to_vec(&json!({"schema": 1, "models": {FIRST: {"ple_gguf": wrong_id}}})).unwrap().as_slice());
        let err = crate::real::prepare::plan(&app, &h, req()).await.expect_err("a PLE table with the wrong split counter is refused");
        assert!(err.contains("shard_missing") && err.contains("table_split"), "the strict PLE proof refusal is kept: {err}");

        // Restore the valid table, then tamper the referenced present source shard: the mixed set must not resolve.
        write(&meta, serde_json::to_vec(&json!({"schema": 1, "models": {FIRST: {"ple_gguf": fx.ple_id}}})).unwrap().as_slice());
        let mut changed = std::fs::read(&fx.source_second).unwrap();
        *changed.last_mut().unwrap() ^= 0x55;
        write(&fx.source_second, &changed);
        let err = crate::real::prepare::plan(&app, &h, req()).await.expect_err("a tampered present mixed shard is refused");
        assert!(err.contains("plan_needs_files"), "the tampered source set is not a coherent row: {err}");
    }

    #[test]
    fn strata_preflight_resolves_the_selected_rows_ple_for_a_source_alias() {
        let fx = fixture("alias");
        let side = plinth_engines::adapter::SideInputs::for_engine(EngineId::Strata);
        ModelStore::new(&fx.lib).set_ple_gguf(&fx.model_id, Some(&fx.ple_id)).unwrap();
        let source = fx.root.parent().unwrap().join("elsewhere").join("Split");
        std::fs::create_dir_all(&source).unwrap();
        let alias = source.join(fx.main.file_name().unwrap());
        std::fs::copy(&fx.main, &alias).unwrap();
        assert_eq!(plinth_engines::manage::model_id_of_file(&fx.lib, &alias), None, "the source alias is not listed by any sidecar");
        let opts = ple_options_for_profile_with_model(&fx.lib, &fx.root, &alias, Some(&fx.model_id), side, None)
            .unwrap_or_else(|u| panic!("{}", u.plain()));
        assert_eq!(opts.ple_gguf.as_deref(), Some(fx.ple.as_path()), "preflight uses the selected row's PLE table");
        stamp_derived(&fx.root, &alias);
        let app = Arc::new(App::for_test(&fx.root));
        ready_or_explain_for_model(&app, &fx.root, EngineId::Strata, &alias, Some(&fx.model_id), &hw(), None)
            .unwrap_or_else(|u| panic!("the preflight uses the selected PLE table: {}", u.plain()));
        let model_for_approval = model_files_for_launch(&alias, EngineId::Strata, Some(&fx.ple)).unwrap_or_else(|u| panic!("{}", u.plain()));
        resolve_model_for_approval_with_ple(&fx.root, &model_for_approval, Some(&fx.ple), &plinth_engines::NoProgress)
            .unwrap_or_else(|u| panic!("the selected PLE table is read for approval: {}", u.plain()));
        let q = plan_blocking_for_model(&app, &fx.root, EngineId::Strata, &alias, Some(&fx.model_id), &hw(), None, &plinth_engines::NoProgress)
            .unwrap_or_else(|u| panic!("the source alias plan uses the selected PLE table: {}", u.plain()));
        let steps = q.json["steps_detail"].as_array().unwrap().iter().map(|s| s.as_str().unwrap_or_default()).collect::<Vec<_>>().join("\n");
        assert!(steps.contains("Alt-PLE.gguf") && steps.contains("--ple-gguf"), "the plan names the selected table: {steps}");
        let approved = check_approvable(&json!({ "q4": q.json.clone() }), "set").unwrap_or_else(|u| panic!("{}", u.plain()));
        hold_to_approved_for_model(&fx.root, &alias, EngineId::Strata, Some(&fx.model_id), Some(&approved))
            .unwrap_or_else(|u| panic!("approval keeps the same selected PLE table: {}", u.plain()));
    }

    /// #364 severe 1: AllowMissingLast must not skip an unlisted physical final shard sitting in the candidate source
    /// directory. The PLE-aware opener tries ModelFiles::from_gguf first and would pair that unverified file.
    #[test]
    fn strata_allow_missing_last_rejects_an_unlisted_physical_last_shard() {
        const FIRST: &str = "set-00001-of-00003.gguf";
        const THIRD: &str = "set-00003-of-00003.gguf";
        let fx = mixed_ple_fixture("u");
        let src_dir = fx.source_first.parent().unwrap().to_path_buf();

        // The proven case still resolves and opens its two present shards through the explicit table.
        let ok = resolve_listed_model_file_allowing_missing_last(&fx.root, &fx.repo, None, FIRST, &fx.model_id, ShardCheck::Fresh)
            .expect("the fixture's proven missing last piece resolves");
        assert_eq!(ok.path, fx.source_first);
        let opened = model_files_for_launch(&ok.path, EngineId::Strata, Some(&fx.ple)).unwrap();
        assert_eq!(opened.shards, vec![fx.source_first.clone(), fx.source_second.clone()]);

        // A real third shard appeared in the source directory but is not one of the row's verified listed parts.
        split_part(&src_dir.join(THIRD), 2, 3, 3, "blk.2.attn_q.weight", true);
        let resolved = resolve_listed_model_file_allowing_missing_last(&fx.root, &fx.repo, None, FIRST, &fx.model_id, ShardCheck::Fresh);
        if let Some(choice) = resolved {
            let bypass = model_files_for_launch(&choice.path, EngineId::Strata, Some(&fx.ple))
                .map(|m| m.shards)
                .unwrap_or_default();
            panic!("an unlisted physical final shard was accepted as missing: path={:?}, opened={:?}", choice.path, bypass);
        }

        // The same holds for a downloader-renamed unlisted last shard.
        std::fs::remove_file(src_dir.join(THIRD)).unwrap();
        split_part(&src_dir.join("set-00003-of-00003-2.gguf"), 2, 3, 3, "blk.2.attn_q.weight", true);
        assert!(
            resolve_listed_model_file_allowing_missing_last(&fx.root, &fx.repo, None, FIRST, &fx.model_id, ShardCheck::Fresh).is_none(),
            "a renamed unlisted physical final shard must also block AllowMissingLast"
        );
    }

    /// #364 severe 4: a verified renamed source alias has a different basename from the library row's first shard.
    /// Start must keep the row id so its PLE table/launch settings still resolve and the mixed model opens.
    #[test]
    fn renamed_source_alias_keeps_the_selected_row_id_and_ple_table() {
        const FIRST: &str = "set-00001-of-00003.gguf";
        const RENAMED_FIRST: &str = "set-00001-of-00003-2.gguf";
        let fx = mixed_ple_fixture("r");
        let src_dir = fx.source_first.parent().unwrap().to_path_buf();
        let renamed = src_dir.join(RENAMED_FIRST);
        std::fs::rename(&fx.source_first, &renamed).unwrap();

        let started = resolve_choice_allowing_missing_last(&fx.root, &fx.repo, None, FIRST, Some(&fx.model_id)).1
            .expect("the verified renamed source alias resolves for the exact row");
        assert_eq!(started, renamed, "the source alias has a renamed basename");
        let recorded = crate::real::engine::launch_model_id(&fx.root, &started, None, Some(&fx.model_id));
        assert_eq!(recorded.as_deref(), Some(fx.model_id.as_str()), "Start must preserve the selected library row id for a renamed alias");
        let opts = ple_options_with_model(&EngLibrary::new(&fx.root), &fx.root, &started, recorded.as_deref(), SideInputs::for_engine(EngineId::Strata)).unwrap();
        assert_eq!(opts.ple_gguf.as_deref(), Some(fx.ple.as_path()), "the recorded row id resolves the saved PLE table");
        let opened = model_files_for_launch(&started, EngineId::Strata, opts.ple_gguf.as_deref()).unwrap();
        assert_eq!(opened.shards, vec![renamed.clone(), fx.source_second.clone()]);
        assert!(model_files_for_launch(&started, EngineId::Strata, None).is_err(), "without the row id the incomplete mixed split cannot open");
    }

    /// #364 severe 5: the Prepare PLE picker's save path must validate against the row's verified source alias, not only
    /// the library folder's first shard (which sees two missing pieces and rejects a legal replacement).
    #[tokio::test]
    async fn ple_picker_setting_accepts_a_proven_mixed_split_replacement_table() {
        let fx = mixed_ple_fixture("p");
        let meta = fx.root.join("models").join(&fx.repo).join("imported").join(plinth_engines::modelmeta::FILE_NAME);
        write(&meta, br#"{"schema":1,"models":{}}"#);
        let englib = EngLibrary::new(&fx.root);
        assert!(ModelStore::new(&englib).get(&fx.model_id).unwrap().ple_gguf.is_none());
        let picked = fx.ple.to_string_lossy().into_owned();
        crate::real::cmds::save_model_ple_setting(fx.root.clone(), fx.model_id.clone(), Some(picked)).await
            .unwrap_or_else(|e| panic!("the picker save path rejects a valid proven replacement table: {e}"));
        assert_eq!(ModelStore::new(&englib).get(&fx.model_id).unwrap().ple_gguf.as_deref(), Some(fx.ple_id.as_str()));
        let side = SideInputs::for_engine(EngineId::Strata);
        let started = resolve_choice_allowing_missing_last(&fx.root, &fx.repo, None, "set-00001-of-00003.gguf", Some(&fx.model_id)).1.unwrap();
        let opts = ple_options_with_model(&EngLibrary::new(&fx.root), &fx.root, &started, Some(&fx.model_id), side).unwrap();
        assert_eq!(opts.ple_gguf.as_deref(), Some(fx.ple.as_path()));
    }

    /// #364 withheld internal clue: auto-load's existence check must accept Strata's proven missing-last PLE route,
    /// while ordinary missing/invalid rows and deleted exact selections stay refused.
    #[test]
    fn auto_load_presence_accepts_proven_strata_ple_and_keeps_refusals() {
        const FIRST: &str = "set-00001-of-00003.gguf";
        let fx = mixed_ple_fixture("l");
        assert!(
            super::super::lifecycle::auto_load_choice_present(&fx.root, &fx.repo, None, FIRST, Some(&fx.model_id), "strata"),
            "auto-load must not skip a ready Strata model whose saved PLE table replaces its missing last shard"
        );
        assert!(
            !super::super::lifecycle::auto_load_choice_present(&fx.root, &fx.repo, None, FIRST, Some(&fx.model_id), "llama_cpp"),
            "llama.cpp keeps the strict complete-split check"
        );
        assert!(
            !super::super::lifecycle::auto_load_choice_present(&fx.root, &fx.repo, None, FIRST, Some("o/gone/imported/x.gguf"), "strata"),
            "a deleted explicit selection is skipped, never replaced by another row"
        );
        let second_bytes = std::fs::read(&fx.source_second).unwrap();
        let mut changed = second_bytes.clone();
        *changed.last_mut().unwrap() ^= 0x55;
        write(&fx.source_second, &changed);
        assert!(
            !super::super::lifecycle::auto_load_choice_present(&fx.root, &fx.repo, None, FIRST, Some(&fx.model_id), "strata"),
            "a tampered present shard still blocks auto-load"
        );
        write(&fx.source_second, &second_bytes);

        // Without an explicit table the ordinary missing-shard refusal still stops the model open.
        let meta = fx.root.join("models").join(&fx.repo).join("imported").join(plinth_engines::modelmeta::FILE_NAME);
        write(&meta, br#"{"schema":1,"models":{}}"#);
        let started = resolve_choice_allowing_missing_last(&fx.root, &fx.repo, None, FIRST, Some(&fx.model_id)).1.expect("present shards resolve");
        let opts = ple_options_with_model(&EngLibrary::new(&fx.root), &fx.root, &started, Some(&fx.model_id), SideInputs::for_engine(EngineId::Strata)).unwrap();
        assert_eq!(opts.ple_gguf, None);
        assert!(model_files_for_launch(&started, EngineId::Strata, None).is_err(), "ordinary missing last remains refused without PLE proof");
    }
}

#[cfg(test)]
mod prepare_probe_error_tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn unsupported_error_keeps_raw_reason_and_serializes_only_the_cause_code() {
        let sup = plinth_engines::Support {
            level: SupportLevel::Unsupported,
            reasons: vec!["raw native refusal".into()],
            warnings: vec!["native warning".into()],
        };
        let err = unsupported_error(EngineId::Strata, &sup, Some(Code::StrataPleMissing));
        assert_eq!(err.coded.code, Code::QengUnsupported);
        assert_eq!(err.coded.params["engine"], json!("Strata"));
        assert_eq!(err.coded.params["reason"], json!("raw native refusal"));
        assert_eq!(err.cause, Some(Coded::new(Code::StrataPleMissing)));
        assert_eq!(err.next, vec![errors::SWITCH_LLAMACPP]);

        let plain: Value = serde_json::from_str(&err.plain()).unwrap();
        assert_eq!(plain["code"], "qeng_unsupported");
        assert_eq!(plain["params"]["reason"], "raw native refusal");
        assert_eq!(plain["cause"]["code"], "strata_ple_missing");
        assert_eq!(plain["cause"]["params"], json!({}), "cause carries no parameters or paths");
        assert!(plain.get("next").is_none(), "the existing plain plan error shape is unchanged");

        let bare = unsupported_error(EngineId::Strata, &sup, None);
        assert!(bare.cause.is_none());
        assert!(serde_json::from_str::<Value>(&bare.plain()).unwrap().get("cause").is_none());
        assert_eq!(bare.next, vec![errors::SWITCH_LLAMACPP]);
    }
}
