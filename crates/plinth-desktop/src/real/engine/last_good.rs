//! A desktop start can borrow a small set of values once. The normal resolver still
//! decides the preset, profile, side inputs and every option outside the allowlist.
mod snapshot;
#[cfg(test)]
mod tests;

use super::{
    now_ms, preset_options, ui, App, Code, EngLibrary, EngineId, InstanceState, LaunchOptions,
    PresetId, UiErr, GO_PARAMS,
};
use plinth_engines::host::RunReport;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use snapshot::{Snapshot, Values};
use std::{fs, io::ErrorKind, path::PathBuf, sync::Arc};

fn digest(value: &impl Serialize) -> String {
    Sha256::digest(serde_json::to_vec(value).expect("serializable snapshot fields"))
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// Never use a supplied model id as a storage path. The library id already includes
// owner/repository/revision and the full relative file name (including quantization).
fn scope(lib: &EngLibrary, id: &str, engine: EngineId) -> Option<String> {
    let root = lib.root().canonicalize().ok()?;
    Some(digest(&(root.to_str()?, id, engine)))
}

fn path(app: &App, key: &str) -> PathBuf {
    app.ui_path
        .with_file_name("last-good")
        .join(format!("{key}.json"))
}

/// Called only after the host completed warm-up, probed and published a live backend.
/// A failed history write must never turn a successful start into a failed one.
pub(super) fn record(
    app: &App,
    lib: &EngLibrary,
    id: &str,
    report: &RunReport,
    opts: &LaunchOptions,
) {
    let engine = report.spec.engine;
    if report.status.state != InstanceState::Ready || report.status.engine != engine {
        return;
    }
    let Some(key) = scope(lib, id, engine) else {
        return;
    };
    let Some(values) = Values::effective(&report.spec, &opts.extra_args) else {
        return;
    };
    let target = path(app, &key);
    let snapshot = Snapshot {
        schema: 2,
        scope: key,
        engine,
        ready_ms: now_ms(),
        values,
    };
    if snapshot.save(&target).is_err() {
        eprintln!("Could not save the last successful desktop launch");
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Preview,
    Apply,
    Undo,
}

#[derive(Deserialize)]
pub(crate) struct Request {
    library: String,
    model: String,
    engine: EngineId,
    action: Action,
    token: Option<String>,
}

struct Preview {
    saved: Snapshot,
    current: Values,
    preset: PresetId,
    profile: Option<String>,
    token: String,
    blocked: Option<&'static str>,
}

type Check<T> = Result<T, &'static str>;

fn preview(app: &App, lib: &EngLibrary, id: &str, engine: EngineId, key: &str) -> Check<Preview> {
    let saved = snapshot::read(&path(app, key), key, engine).map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            "empty"
        } else {
            "damaged"
        }
    })?;
    use plinth_engines::launchfile::{LaunchFiles, DIR};
    if EngineId::for_native_pack(std::path::Path::new(id)).is_some_and(|e| e != engine) {
        return Err("unavailable");
    }
    let params = app.ui_path.with_file_name(DIR);
    let files = LaunchFiles::new(&params);
    let fingerprint = || {
        files
            .read(id)
            .map(|entry| entry.map(|v| v.fingerprint))
            .map_err(|_| "unavailable")
    };
    let before = fingerprint()?;
    let launch =
        plinth_engines::modelmeta::resolve_launch_with_params(lib, id, None, false, Some(&params))
            .map_err(|_| "unavailable")?;
    if before != fingerprint()? {
        return Err("changed");
    }
    // defaultProfileFor only selects a matching engine and never masks a launch file.
    let (preset, opts, profile) =
        if before.is_some() || (launch.profile.is_some() && launch.engine == engine) {
            if launch.engine != engine {
                return Err("unavailable");
            }
            (launch.preset, launch.options, launch.profile)
        } else {
            // Main's desktop fallback is keyed only by repo/file. Never write back to it.
            // A disk edit invisible to the running desktop invalidates the preview.
            let mut parts = id.splitn(4, '/');
            let repo = format!(
                "{}/{}",
                parts.next().ok_or("unavailable")?,
                parts.next().ok_or("unavailable")?
            );
            let file = parts.nth(1).ok_or("unavailable")?;
            let disk: Value = match fs::read(&app.ui_path) {
                Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| "changed")?,
                Err(e) if e.kind() == ErrorKind::NotFound => Value::Null,
                Err(_) => return Err("changed"),
            };
            let base = &disk["presets"][&repo][file];
            if app.ui.lock().unwrap()["presets"][&repo][file] != *base {
                return Err("changed");
            }
            let (preset, opts) = preset_options(base).map_err(|_| "unavailable")?;
            (preset, opts, None)
        };
    // A profile can contain user-supplied paths and extra arguments. Do not expose
    // them in the preview or keep them in the pending map.
    let token = digest(&(
        &saved,
        &before,
        &launch.draft,
        &launch.ple,
        preset,
        &profile,
        serde_json::to_value(&opts).map_err(|_| "unavailable")?,
    ));
    let current = Values::current(&opts);
    let mut after = opts.clone();
    saved.values.overlay(&mut after);
    let blocked = if !opts.extra_args.is_empty() {
        Some("extras")
    } else if current == Values::current(&after) {
        Some("same")
    } else {
        None
    };
    Ok(Preview {
        saved,
        current,
        preset,
        profile,
        token,
        blocked,
    })
}

fn request(app: &App, lib: &EngLibrary, req: Request) -> Check<Value> {
    let key = scope(lib, &req.model, req.engine).ok_or("unavailable")?;
    let pending = app.pending_restore.lock().unwrap().get(&key).cloned();
    if matches!(req.action, Action::Undo) {
        let mut map = app.pending_restore.lock().unwrap();
        if req.token.is_none() || map.get(&key) != req.token.as_ref() {
            return Err("changed");
        }
        map.remove(&key);
        return Ok(json!({"status":"undone"}));
    }
    let p = match preview(app, lib, &req.model, req.engine, &key) {
        Ok(p) => p,
        Err(status) => return Ok(json!({"status":status, "pending":pending})),
    };
    if matches!(req.action, Action::Apply) {
        if req.token.as_ref() != Some(&p.token) || p.blocked.is_some() {
            return Err("changed");
        }
        let mut map = app.pending_restore.lock().unwrap();
        if map.contains_key(&key) {
            return Err("changed");
        }
        map.insert(key, p.token.clone());
        return Ok(json!({"status":"staged", "pending":p.token}));
    }
    Ok(json!({
        "status": if pending.is_some() && pending.as_ref() != Some(&p.token) { "changed" }
            else if pending.is_some() { "staged" } else { p.blocked.unwrap_or("preview") },
        "current":p.current, "saved":p.saved.values, "ready_ms":p.saved.ready_ms,
        "token":p.token, "pending":pending,
    }))
}

#[tauri::command]
pub(crate) async fn last_good_config(
    app: tauri::State<'_, Arc<App>>,
    req: Request,
) -> Result<Value, String> {
    let lib = EngLibrary::new(app.library_root().await);
    if plinth_runtime::library::resolved_display(lib.root()).to_string_lossy() != req.library {
        return Ok(json!({"status":"changed"}));
    }
    Ok(request(&app, &lib, req).unwrap_or_else(|status| json!({"status":status})))
}

/// Take only the matching confirmation. Recheck disk, the snapshot and the options
/// actually selected by this start. A stale confirmation never silently changes a launch.
pub(super) fn apply_once(
    app: &App,
    lib: &EngLibrary,
    id: &str,
    engine: EngineId,
    preset: PresetId,
    profile: Option<&str>,
    opts: &mut LaunchOptions,
) -> Result<(), UiErr> {
    if app.pending_restore.lock().unwrap().is_empty() {
        return Ok(());
    }
    let Some(key) = scope(lib, id, engine) else {
        return Ok(());
    };
    let Some(token) = app.pending_restore.lock().unwrap().get(&key).cloned() else {
        return Ok(());
    };
    let stale = || {
        ui(
            Code::InvalidPreset,
            &[("detail", json!(crate::i18n::tr("lastGood.changed", &[])))],
            &[GO_PARAMS],
        )
    };
    let p = preview(app, lib, id, engine, &key).map_err(|_| {
        // A changed or unreadable input invalidates this token, even if the file is
        // later restored. Never remove a replacement staged during the disk read.
        let mut pending = app.pending_restore.lock().unwrap();
        if pending.get(&key) == Some(&token) {
            pending.remove(&key);
        }
        stale()
    })?;
    // A different profile is a different launch. Keep the confirmed default for its own start.
    if p.profile.as_deref() != profile && token == p.token {
        return Ok(());
    }
    let mut pending = app.pending_restore.lock().unwrap();
    if pending.get(&key) != Some(&token) {
        return Err(stale());
    }
    // An external edit may already have applied every recorded value. Consume
    // the confirmation without touching options or blocking a normal launch.
    let mut restored = opts.clone();
    p.saved.values.overlay(&mut restored);
    if restored == *opts {
        pending.remove(&key);
        return Ok(());
    }
    if token != p.token {
        pending.remove(&key);
        return Err(stale());
    }
    if p.blocked.is_some()
        || p.preset != preset
        || p.profile.as_deref() != profile
        || p.current != Values::current(opts)
        || !opts.extra_args.is_empty()
    {
        return Err(stale());
    }
    pending.remove(&key);
    *opts = restored;
    Ok(())
}
