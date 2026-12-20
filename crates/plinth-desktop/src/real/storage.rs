//! Settings → Storage (issue #125): the model library folder, the roots the person knows, and moving the library to
//! another folder or disk.
//!
//! Three actions, three meanings, and the screen says which is which:
//!
//! * **Add a folder** (`library_root_add`) lists it as a known root and creates the library layout in it. The active root
//!   does not change.
//! * **Only change the path** (`library_root_activate` with `mode: "path"`) makes it the active root. No file moves and
//!   nothing is deleted: the old root stays in the list, and switching back is one click.
//! * **Move the models** (`mode: "move"`) first copies or renames everything the library holds, checks it, and only then
//!   makes the new folder active (`plinth_runtime::library::migrate`). The progress and the refusal both reach the screen
//!   as events and codes, never as a sentence built here.
//! * **Remove from the list** (`library_root_forget`, issue #292) takes a folder the person picked by mistake out of the
//!   known roots. Nothing on the disk is created, moved or deleted, and the folder in use is refused: the person switches
//!   first, so the library always has a folder it is at.
//!
//! `PLINTH_DATA_DIR` is a different thing and the card says so: it moves the settings folder (and with it every library
//! root), while this page changes only where the models live.

use super::{
    engine,
    errors::{self, err, UiErr},
    settings,
    state::{App, MoveStart},
};
use plinth_core::msg::{Code, Coded, HasCode};
use plinth_runtime::library::migrate::{self, CancelToken, MovePlan, MoveProgress, MoveSink, MoveState};
use plinth_runtime::Settings;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc, Mutex, OnceLock},
};
use tauri::{AppHandle, Emitter, State};

type A<'a> = State<'a, Arc<App>>;
type R<T> = Result<T, String>;

/// The event the screen listens to. Payload: one [`MoveProgress`] plus `pct`.
pub const MOVE_EVENT: &str = "library://move";

/// What the storage card asks for: a folder on this PC.
#[derive(Deserialize)]
pub struct PathArg {
    path: String,
}

/// `library_root_activate`: the folder, and what to do with the files it does not hold yet.
#[derive(Deserialize)]
pub struct ActivateArg {
    path: String,
    /// `path` (only change the active root) or `move` (move the models first).
    #[serde(default)]
    mode: String,
}

/// The move that runs now, if any: its cancel switch, its target and its last progress. One at a time.
struct MoveJob {
    cancel: CancelToken,
    target: PathBuf,
    last: Option<MoveProgress>,
}

fn job() -> &'static Mutex<Option<MoveJob>> {
    static JOB: OnceLock<Mutex<Option<MoveJob>>> = OnceLock::new();
    JOB.get_or_init(|| Mutex::new(None))
}

/// The known roots as the card shows them: the folder, whether it is the active one, whether it exists now and how much
/// room its volume has. Free space is read with the same call the rest of the app uses.
pub fn roots_view(s: &Settings, active: &Path) -> Value {
    let active = s.known_library_root(active).cloned();
    Value::Array(
        s.library_roots
            .iter()
            .map(|r| {
                let exists = r.is_dir();
                let (free, total) = if exists { space(r) } else { (0, 0) };
                json!({
                    // The spelling the person chose (kept as it is in settings.json) and the absolute folder it names,
                    // which is what the card shows (#126: a nested folder such as D:\AI\models\llm works).
                    "path": r.to_string_lossy(),
                    "resolved": shown(r),
                    "active": active.as_deref() == Some(r.as_path()),
                    "exists": exists,
                    "free_bytes": free,
                    "total_bytes": total,
                })
            })
            .collect(),
    )
}

/// The folder as a person reads it: absolute and resolved, with Windows' `\\?\` prefix dropped.
fn shown(p: &Path) -> String {
    plinth_runtime::library::resolved_display(p).to_string_lossy().into_owned()
}

/// The checks every folder passes before it may hold the library: it is an absolute path, it is not the current library
/// or inside it (or around it), it can be created (nested folders included), it resolves (a link that points at itself
/// does not), and it can be written to. Runs on a blocking thread: the commands call it from `spawn_blocking`.
fn prepare_folder(target: &Path, current: Option<&Path>) -> R<()> {
    if !target.is_absolute() {
        return Err(UiErr::of(Coded::new(Code::LibFolderUnusable).path("path", target)).plain());
    }
    if let Some(src) = current {
        let (cs, ct) = (canonical_key(src), canonical_key(target));
        if cs == ct || ct.starts_with(&cs) || cs.starts_with(&ct) {
            return Err(UiErr::of(Coded::new(Code::LibMoveInside).path("source", src).path("target", target)).plain());
        }
    }
    plinth_runtime::Library::open(target).map_err(|e| errors::from_runtime(&e).plain())?;
    if std::fs::canonicalize(target).is_err() {
        return Err(UiErr::of(Coded::new(Code::LibFolderUnusable).path("path", target)).plain());
    }
    // Library::open makes the folders; writing a byte to a fresh, uniquely named temporary file proves the folder takes
    // files even when the system let the folders be made (a read-only parent with the folders already there, a quota, a
    // locked volume). Creating it with `create_new` never opens, truncates or deletes an existing user file, even one
    // named like the old fixed `.plinth-write-test` probe; it is removed when `probe` drops.
    let mut probe = match tempfile::Builder::new().prefix(".plinth-write-test-").tempfile_in(target.join("store")) {
        Ok(f) => f,
        Err(_) => return Err(UiErr::of(Coded::new(Code::PermissionDenied).path("path", target)).plain()),
    };
    if std::io::Write::write_all(probe.as_file_mut(), b"x").is_err() {
        return Err(UiErr::of(Coded::new(Code::PermissionDenied).path("path", target)).plain());
    }
    drop(probe);
    Ok(())
}

/// One folder, however it is spelled (Windows case, a trailing separator, a junction). `canonicalize` where the folder
/// exists; the deepest existing ancestor plus the rest where it does not, so a new nested folder still compares.
fn canonical_key(p: &Path) -> PathBuf {
    let mut existing = p.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(c) = std::fs::canonicalize(&existing) {
            let mut out = c;
            for name in tail.iter().rev() {
                out.push(name);
            }
            return out;
        }
        match (existing.file_name().map(|n| n.to_os_string()), existing.parent().map(|x| x.to_path_buf())) {
            (Some(name), Some(parent)) => {
                tail.push(name);
                existing = parent;
            }
            _ => {
                let s = p.to_string_lossy().replace('/', "\\");
                return PathBuf::from(s.trim_end_matches('\\').to_ascii_lowercase());
            }
        }
    }
}

fn space(dir: &Path) -> (u64, u64) {
    match (fs4::available_space(dir), fs4::total_space(dir)) {
        (Ok(free), Ok(total)) => (free, total),
        _ => (0, 0),
    }
}

/// The move running now, for a screen that was opened after it started.
pub fn move_status() -> Value {
    let g = job().lock().unwrap();
    match g.as_ref().and_then(|j| j.last.as_ref().map(|p| (j, p))) {
        Some((j, p)) => {
            let mut v = move_payload(p);
            v["target"] = json!(j.target.to_string_lossy());
            v
        }
        None => Value::Null,
    }
}

fn move_payload(p: &MoveProgress) -> Value {
    let mut v = serde_json::to_value(p).unwrap_or_else(|_| json!({}));
    v["pct"] = json!(p.pct());
    v
}

/// The event a refused move sends: no byte was written, and the message names what has to be waited for or changed.
fn failed(coded: &Coded) -> MoveProgress {
    MoveProgress {
        state: MoveState::Failed,
        files_done: 0,
        files_total: 0,
        bytes_done: 0,
        bytes_total: 0,
        label: String::new(),
        message: Some(coded.clone()),
        left_behind: Vec::new(),
    }
}

/// A move whose copy has finished but whose settings change is still to come.
fn running() -> bool {
    job().lock().unwrap().as_ref().is_some_and(|j| j.last.as_ref().is_none_or(|p| p.state == MoveState::Running))
}

/// The folder a command names, checked for shape only (what it holds is the planner's business).
fn folder(path: &str) -> R<PathBuf> {
    let p = path.trim();
    if p.is_empty() {
        return Err(err(Code::SettingsNoLocation, &[]));
    }
    Ok(PathBuf::from(p))
}

/// Add a folder to the known roots without making it active. The library layout is created now, so a folder the person
/// cannot write to is refused here instead of in the middle of a download.
#[tauri::command]
pub async fn library_root_add(app: A<'_>, req: PathArg) -> R<Value> {
    let p = folder(&req.path)?;
    let open = p.clone();
    tokio::task::spawn_blocking(move || prepare_folder(&open, None))
        .await
        .map_err(|e| errors::err(Code::InternalError, &[("detail", json!(e.to_string()))]))??;
    app.change_settings(move |s| {
        s.add_library_root(&p);
    })
    .await
    .map_err(|e| errors::from_runtime(&e).plain())?;
    Ok(settings::get(app.inner()).await)
}

/// Take a known folder out of the list (issue #292). Nothing on disk is touched: the folder and every file in it stay
/// exactly as they are, and only the folders Plinth offers here stop naming it. The folder in use is refused, so the
/// library is never left without the folder it is at — the person switches first with "Use this folder".
#[tauri::command]
pub async fn library_root_forget(handle: AppHandle, app: A<'_>, req: PathArg) -> R<Value> {
    let p = folder(&req.path)?;
    if same_folder(&app.library_root().await, &p) {
        return Err(err(Code::LibRootInUse, &[]));
    }
    let target = p.clone();
    app.change_settings(move |s| {
        s.forget_library_root(&target);
    })
    .await
    .map_err(|e| errors::from_runtime(&e).plain())?;
    app.log(&handle, "info", "library", format!("{} left the known folders (the folder and every file in it are untouched)", p.display()));
    Ok(settings::get(app.inner()).await)
}

/// Pin the folder Plinth picked automatically for this PC as the person's explicit choice (issue #292: "Keep this
/// folder" on the first-run card). The folder passes the same writability check as any other switch, so an unwritable
/// suggested folder is refused instead of saved; nothing is moved or deleted, and an already explicit folder is left
/// unchanged.
#[tauri::command]
pub async fn library_root_keep(handle: AppHandle, app: A<'_>) -> R<Value> {
    if app.instance.lock().unwrap().state != "stopped" {
        return Err(blocked(Code::LibMoveBlockedRunning));
    }
    // Pinning the current root does not change the library, but must not
    // race another switch and accidentally restore its old path.
    let _pin = app.audio_library.try_write().map_err(|_| blocked(Code::LibMoveBlockedBusy))?;
    let target = app.library_root().await;
    if app.settings().active_library.as_deref().is_some_and(|a| same_folder(a, &target)) {
        return Ok(settings::get(app.inner()).await);
    }
    keep_automatic_folder(app.inner(), &target).await?;
    app.log(&handle, "info", "library", format!("The model library folder {} was kept as this computer's chosen folder (nothing was moved or deleted)", target.display()));
    Ok(settings::get(app.inner()).await)
}

/// Return to the automatic library folder (issue #292 review): undo of a first-run pick made from Plinth's own choice
/// clears the explicit root so a later start follows this PC's default again. Nothing on disk is moved or deleted and the
/// known roots stay as they are.
#[tauri::command]
pub async fn library_root_automatic(handle: AppHandle, app: A<'_>) -> R<Value> {
    if app.instance.lock().unwrap().state != "stopped" {
        return Err(blocked(Code::LibMoveBlockedRunning));
    }
    if app.settings().active_library.is_none() {
        return Ok(settings::get(app.inner()).await);
    }
    let _audio = super::audio_hosts::begin_audio_library_change(app.inner()).await
        .ok_or_else(|| blocked(Code::LibMoveBlockedRunning))?;
    let previous = clear_library_choice(app.inner()).await?;
    if previous.is_none() {
        return Ok(settings::get(app.inner()).await);
    }
    let target = app.library_root().await;
    if let Err(e) = engine::ensure_host(&app, &handle, &target).await {
        let restore = previous.clone();
        let _ = app.change_settings(move |s| {
            s.active_library = restore;
        })
        .await;
        if let Some(old) = previous {
            let _ = engine::ensure_host(&app, &handle, &old).await;
        }
        return Err(e.plain());
    }
    app.log(&handle, "info", "library", format!("The model library is back to the folder Plinth picks for this computer: {} (nothing was moved or deleted)", target.display()));
    Ok(settings::get(app.inner()).await)
}

/// What moving the library to this folder would take, before anything is written: the files, the bytes that must fit on
/// the target and whether they do. One volume is a rename, which needs no space at all.
#[tauri::command]
pub async fn library_root_plan(app: A<'_>, req: PathArg) -> R<Value> {
    let target = folder(&req.path)?;
    let source = app.library_root().await;
    let writing = app.running_tasks();
    let writers = app.library_writers.load(Ordering::SeqCst);
    let plan = tokio::task::spawn_blocking(move || migrate::plan_move(&source, &target))
        .await
        .map_err(|e| errors::err(Code::InternalError, &[("detail", json!(e.to_string()))]))?
        .map_err(|e| errors::from_runtime(&e).plain())?;
    let mut v = plan_json(&plan);
    // What else would make a move refuse right now: the tasks still writing into the library (a live download or
    // conversion), and the engine update. The screen disables the move and says why; the command checks again.
    v["writing"] = json!(writing);
    // An import, a removal or a cleanup running now: it has no task id, and it is refused while a move runs.
    v["writers"] = json!(writers);
    Ok(v)
}

fn plan_json(p: &MovePlan) -> Value {
    json!({
        "source": p.source.to_string_lossy(),
        "target": p.target.to_string_lossy(),
        "dirs": p.dirs,
        "files": p.files,
        "bytes": p.bytes,
        "free_bytes": p.free_bytes,
        "same_volume": p.same_volume,
        "fits": p.fits,
        // An unfinished download stops a move, and so does a model whose import references files outside the root: the
        // card names both instead of letting the move fail later.
        "parts": p.parts,
        "external": p.external,
    })
}

/// Check the automatic folder like any other library switch (absolute, writable, library layout created), then record
/// its path as the person's explicit choice (issue #292: "Keep this folder"). Nothing on disk is moved or deleted.
async fn keep_automatic_folder(app: &Arc<App>, target: &Path) -> R<()> {
    let open = target.to_path_buf();
    tokio::task::spawn_blocking(move || prepare_folder(&open, None))
        .await
        .map_err(|e| errors::err(Code::InternalError, &[("detail", json!(e.to_string()))]))??;
    let pin = target.to_path_buf();
    app.change_settings(move |s| {
        s.activate_library(&pin);
    })
    .await
    .map_err(|e| errors::from_runtime(&e).plain())?;
    Ok(())
}

/// Clear the explicit library choice so the folder Plinth picks for this PC is used again (issue #292: undo of a pick
/// made from the automatic folder). Returns the folder that was explicitly active before, or None when already
/// automatic. The known roots and every file on disk stay exactly as they are.
async fn clear_library_choice(app: &Arc<App>) -> R<Option<PathBuf>> {
    let previous = app.settings().active_library.clone();
    if previous.is_none() {
        return Ok(None);
    }
    app.change_settings(|s| {
        s.use_automatic_library();
    })
    .await
    .map_err(|e| errors::from_runtime(&e).plain())?;
    Ok(previous)
}

/// Make a known root active. `path` leaves every file where it is; `move` first moves the library into it and only then
/// makes it active. Both refuse while a model runs: the engine holds the old folder's files.
#[tauri::command]
pub async fn library_root_activate(handle: AppHandle, app: A<'_>, req: ActivateArg) -> R<Value> {
    let target = folder(&req.path)?;
    let move_it = match req.mode.as_str() {
        "" | "path" => false,
        "move" => true,
        _ => return Err(err(Code::InvalidRequest, &[("detail", json!("mode must be path or move"))])),
    };
    if app.instance.lock().unwrap().state != "stopped" {
        return Err(blocked(Code::LibMoveBlockedRunning));
    }
    let source = app.library_root().await;
    if same_folder(&source, &target) {
        // Picking the folder already in use changes nothing: in particular a first-run pick of Plinth's automatic folder
        // must not pin it without "Keep this folder", which records it explicitly through `library_root_keep`.
        return Ok(json!({ "settings": settings::get(app.inner()).await, "move": Value::Null }));
    }
    let audio = super::audio_hosts::begin_audio_library_change(app.inner()).await
        .ok_or_else(|| blocked(Code::LibMoveBlockedRunning))?;
    // A concurrent switch may have committed while this request read its source.
    if !same_folder(&source, &app.library_root().await) {
        return Err(blocked(Code::LibMoveBlockedBusy));
    }
    if move_it {
        if running() {
            return Err(blocked(Code::LibMoveBlockedBusy));
        }
        // The gate: refuse while any download, conversion or install is running, and hold new ones out until the move
        // ends. Taken before the plan, so the plan and the move see the same library.
        let gate = app.begin_move()?;
        let (from, to) = (source.clone(), target.clone());
        let plan = tokio::task::spawn_blocking(move || migrate::plan_move(&from, &to))
            .await
            .map_err(|e| errors::err(Code::InternalError, &[("detail", json!(e.to_string()))]))?
            .map_err(|e| errors::from_runtime(&e).plain())?;
        plan.check_space().map_err(|e| errors::from_runtime(&e).plain())?;
        start_move(app.inner().clone(), handle, plan, gate, audio)?;
        return Ok(json!({ "settings": settings::get(app.inner()).await, "move": move_status() }));
    }
    // The new root gets the library layout now (a nested folder is created whole), then the settings say it is active.
    let (open, current) = (target.clone(), source.clone());
    tokio::task::spawn_blocking(move || prepare_folder(&open, Some(&current)))
        .await
        .map_err(|e| errors::err(Code::InternalError, &[("detail", json!(e.to_string()))]))??;
    let previous = app.settings().active_library.clone();
    app.change_settings({
            let target = target.clone();
            move |s| {
                s.activate_library(&target);
            }
        })
        .await
        .map_err(|e| errors::from_runtime(&e).plain())?;
    // The engine host lives around one root: it is rebuilt around the new one here, and a refusal (a model started in the
    // meantime) puts the old root back rather than leaving the app on a root its engine cannot reach.
    if let Err(e) = engine::ensure_host(&app, &handle, &target).await {
        let restore_to = previous.clone().unwrap_or_else(|| source.clone());
        let restore = app
            .change_settings(move |s| {
                s.active_library = Some(restore_to);
            })
            .await;
        let _ = engine::ensure_host(&app, &handle, &source).await;
        if let Err(e2) = restore {
            app.log(&handle, "error", "library", format!("The old library root could not be put back after a refused switch: {e2}"));
        }
        return Err(e.plain());
    }
    app.log(&handle, "info", "library", format!("The model library is now {} (only the path changed: no file was moved or deleted)", target.display()));
    Ok(json!({ "settings": settings::get(app.inner()).await, "move": Value::Null }))
}

fn blocked(code: Code) -> String {
    UiErr::new(Coded::new(code), &[errors::GO_WORKSPACE]).plain()
}

/// Stop the move running now. It is taken back whole: the half-written copy is removed and no source file is touched.
#[tauri::command]
pub fn library_move_cancel() -> Value {
    if let Some(j) = job().lock().unwrap().as_ref() {
        j.cancel.cancel();
    }
    move_status()
}

/// For a screen that opens while a move runs (the card draws the bar from this).
#[tauri::command]
pub fn library_move_status() -> Value {
    move_status()
}

/// Starts the move on a background task: the copy runs on a blocking thread, the settings change after it, and everything
/// the person needs to see is an event on [`MOVE_EVENT`].
fn start_move(app: Arc<App>, handle: AppHandle, plan: MovePlan, gate: MoveStart,
    audio: tokio::sync::OwnedRwLockWriteGuard<()>) -> R<()> {
    let cancel = CancelToken::default();
    {
        let mut g = job().lock().unwrap();
        if g.is_some() {
            return Err(blocked(Code::LibMoveBlockedBusy));
        }
        *g = Some(MoveJob { cancel: cancel.clone(), target: plan.target.clone(), last: None });
    }
    let sink = EmitSink { handle: handle.clone() };
    let target = plan.target.clone();
    tauri::async_runtime::spawn(async move {
        // The gate lives until the settings say the new root is the library: no task can start writing into either folder
        // in between, and it is released however this task ends.
        let _gate = gate;
        let _audio = audio;
        let (source, refresh_target) = (plan.source.clone(), target.clone());
        let res = tokio::task::spawn_blocking(move || {
            // The library's own locks, for the length of the copy: no download can register while they are held, and the
            // store cannot be written. The check below is made inside them, so it sees every download that started before
            // the move and holds out every one that would start after (issue #125).
            let lib = match plinth_runtime::Library::open(&source) {
                Ok(l) => l,
                Err(e) => {
                    let c = e.coded();
                    sink.emit(&failed(&c));
                    return Err(c);
                }
            };
            let lock = lib.lock_move();
            let parts = plinth_runtime::library::partial_names(&lib.downloads_dir());
            let blocked = if !parts.is_empty() {
                Some(Coded::new(Code::LibMoveUnfinished).with("files", json!(parts)))
            } else {
                let active = lock.active_downloads();
                (!active.is_empty()).then(|| Coded::new(Code::LibMoveWriting).with("tasks", json!(active)))
            };
            if let Some(c) = blocked {
                sink.emit(&failed(&c));
                return Err(c);
            }
            // Library::open creates any missing layout folder (downloads, derived, ...). Plan again after it and after
            // the move lock, so a folder Plinth itself just made is part of the move rather than looking like a late
            // write from another process.
            let work = match migrate::plan_move(&source, &refresh_target) {
                Ok(work) => work,
                Err(e) => {
                    let c = e.coded();
                    sink.emit(&failed(&c));
                    return Err(c);
                }
            };
            if let Err(e) = work.check_space() {
                let c = e.coded();
                sink.emit(&failed(&c));
                return Err(c);
            }
            migrate::move_library(&work, &sink, &cancel).map_err(|e| e.coded())
        })
        .await
        .unwrap_or_else(|e| Err(Coded::new(Code::InternalError).with("detail", format!("the move task ended: {e}"))));
        let recovery_paths = job()
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|j| j.last.as_ref())
            .map(|p| p.left_behind.clone())
            .unwrap_or_default();
        match res {
            Ok(out) => {
                if let Err(e) = app
                    .change_settings({
                        let target = target.clone();
                        move |s| {
                            s.activate_library(&target);
                        }
                    })
                    .await
                {
                    app.log(&handle, "error", "library", format!("The library moved to {} but the settings could not be saved: {e}", target.display()));
                }
                if let Err(e) = engine::ensure_host(&app, &handle, &target).await {
                    app.log(&handle, "warn", "library", format!("The library moved to {}; the engine host is rebuilt at the next start: {}", target.display(), e.english()));
                }
                app.log(&handle, "info", "library", format!(
                    "The model library moved to {}: {} files, {} bytes, {}",
                    target.display(),
                    out.files,
                    out.bytes,
                    if out.copied { "copied and verified" } else { "renamed on the same volume" }
                ));
                for dir in &out.left_behind {
                    app.log(&handle, "warn", "library", format!("Plinth left files untouched after the move at {}. Nothing there was deleted; check the folder before deleting anything in it.", dir.display()));
                }
            }
            Err(coded) => {
                app.log(&handle, "error", "library", format!(
                    "The move to {} did not finish, and the library is still at its old root: {}",
                    target.display(),
                    coded.english()
                ));
                for dir in &recovery_paths {
                    app.log(&handle, "warn", "library", format!("The failed move left files untouched at {}. Nothing there was deleted; check the folder before deleting anything in it.", dir.display()));
                }
            }
        }
        *job().lock().unwrap() = None;
    });
    Ok(())
}

/// Sends every progress event to the screen and keeps the last one for a screen that opens meanwhile.
struct EmitSink {
    handle: AppHandle,
}

impl MoveSink for EmitSink {
    fn emit(&self, p: &MoveProgress) {
        if let Some(j) = job().lock().unwrap().as_mut() {
            j.last = Some(p.clone());
        }
        let _ = self.handle.emit(MOVE_EVENT, move_payload(p));
    }
}

/// One folder, however it is spelled: through a junction, with a trailing separator, or (on Windows) in another case.
fn same_folder(a: &Path, b: &Path) -> bool {
    let key = |p: &Path| {
        let full = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let s = full.to_string_lossy().to_string();
        #[cfg(windows)]
        {
            s.trim_start_matches(r"\\?\").replace('/', r"\").trim_end_matches('\\').to_ascii_lowercase()
        }
        #[cfg(not(windows))]
        {
            s.trim_end_matches('/').to_string()
        }
    };
    key(a) == key(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_roots_view_marks_the_active_root_and_reads_its_free_space() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("A"), d.path().join("B"));
        std::fs::create_dir_all(&a).unwrap();
        let mut s = Settings::default();
        s.add_library_root(&a);
        s.add_library_root(&b);
        s.active_library = Some(a.clone());
        let v = roots_view(&s, &a);
        let rows = v.as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["path"], json!(a.to_string_lossy()));
        assert_eq!(rows[0]["active"], true);
        assert_eq!(rows[0]["exists"], true);
        assert!(rows[0]["free_bytes"].as_u64().unwrap() > 0, "the free space of a real folder is read");
        // the folder that does not exist yet is listed with no free space and is not active
        assert_eq!(rows[1]["exists"], false);
        assert_eq!(rows[1]["active"], false);
        assert_eq!(rows[1]["free_bytes"], 0);
        // the same folder under another spelling still marks the row it names
        assert_eq!(roots_view(&s, &a.join(".")).as_array().unwrap()[0]["active"], true);
    }

    #[test]
    fn a_folder_is_one_root_however_it_is_spelled() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("A");
        std::fs::create_dir_all(&a).unwrap();
        assert!(same_folder(&a, &a.join(".")));
        assert!(same_folder(&a, &Path::new(&format!("{}{}", a.display(), std::path::MAIN_SEPARATOR))));
        assert!(!same_folder(&a, &d.path().join("B")));
    }

    #[test]
    fn a_move_progress_carries_its_fraction_for_the_bar() {
        let p = MoveProgress { state: MoveState::Running, files_done: 1, files_total: 4, bytes_done: 25, bytes_total: 100, label: "models/x".into(), message: None, left_behind: Vec::new() };
        let v = move_payload(&p);
        assert_eq!(v["pct"], 0.25);
        assert_eq!(v["state"], "running");
        assert_eq!(v["label"], "models/x");
        let done = MoveProgress { state: MoveState::Done, ..p };
        assert_eq!(move_payload(&done)["pct"], 1.0);
    }

    /// Issue #126: the folder a person picks may be a nested one (D:\AI\models\llm), and it is created whole, checked to
    /// be writable, resolved to an absolute path for the screen — and refused when it would sit inside the library it
    /// replaces, so a move or a switch can never swallow its own files.
    #[test]
    fn a_nested_folder_is_created_checked_and_shown_an_absolute_path() {
        let d = tempfile::tempdir().unwrap();
        let nested = d.path().join("AI").join("models").join("llm");
        assert!(!nested.exists());
        prepare_folder(&nested, None).unwrap();
        for sub in ["store", "models", "engines", "derived", "runs", "downloads"] {
            assert!(nested.join(sub).is_dir(), "{sub} was created");
        }
        assert!(!std::fs::read_dir(nested.join("store")).unwrap().any(|e| e.ok().is_some_and(|e| e.file_name().to_string_lossy().starts_with(".plinth-write-test"))), "the probe was removed");
        assert!(same_folder(&nested, &nested.join(".")), "the folder resolves, so a link loop was not accepted");
        assert_eq!(shown(&nested.join(".")), shown(&nested), "the card shows one absolute path however it is spelled");
        assert!(Path::new(&shown(&nested)).is_absolute());

        // The library itself, a folder inside it, and a folder around it are all refused.
        let inside = nested.join("store").join("deeper");
        assert!(prepare_folder(&inside, Some(&nested)).is_err());
        assert!(prepare_folder(&nested, Some(&nested)).is_err());
        assert!(prepare_folder(d.path(), Some(&nested)).is_err());
        // A relative path is refused instead of being created in whatever folder the app happens to run in.
        assert!(prepare_folder(Path::new("relative/lib"), None).is_err());
    }

    #[test]
    fn the_resolved_key_matches_the_folder_behind_a_new_nested_path() {
        let d = tempfile::tempdir().unwrap();
        let nested = d.path().join("a").join("b");
        assert_eq!(canonical_key(&nested), canonical_key(&d.path().join("a").join(".").join("b")));
        std::fs::create_dir_all(&nested).unwrap();
        assert_eq!(canonical_key(&nested), canonical_key(&nested.join(".")));
    }

    /// Issue #292 review: the writability probe is a fresh unique file, so a person's existing file named like the old
    /// fixed `.plinth-write-test` probe is never overwritten or deleted by a folder check.
    #[test]
    fn a_user_file_named_like_the_write_probe_is_never_overwritten_or_deleted() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("A");
        let store = a.join("store");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(store.join(".plinth-write-test"), b"precious user bytes").unwrap();
        prepare_folder(&a, None).unwrap();
        assert_eq!(std::fs::read(store.join(".plinth-write-test")).unwrap(), b"precious user bytes");
        let leftovers: Vec<String> = std::fs::read_dir(&store).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with(".plinth-write-test-")).collect();
        assert!(leftovers.is_empty(), "the temporary probe was removed: {leftovers:?}");
    }

    /// Issue #292 review: "Keep this folder" checks the automatic folder is writable (refusing an unusable one instead
    /// of saving it) and pins it as the explicit choice; undo clears that choice while leaving the known list and files
    /// on disk untouched.
    #[tokio::test]
    async fn keeping_the_automatic_folder_checks_writability_pins_it_and_returning_to_automatic_unpins_it() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("A");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::write(a.join("model.bin"), b"bytes").unwrap();
        std::fs::create_dir_all(a.join("store")).unwrap();
        std::fs::write(a.join("store").join(".plinth-write-test"), b"user bytes").unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = None;
        app.settings.lock().unwrap().library_roots.clear();

        // A folder that cannot hold the library is refused and never becomes the stored choice.
        let blocker = d.path().join("blocker");
        std::fs::write(&blocker, b"not a folder").unwrap();
        assert!(keep_automatic_folder(&app, &blocker.join("Plinth")).await.is_err(), "an unwritable folder is refused");
        assert_eq!(app.settings().active_library, None, "the refused folder was not pinned");
        assert_eq!(app.store.load().unwrap().active_library, None);

        keep_automatic_folder(&app, &a).await.unwrap();
        let kept = app.store.load().unwrap();
        assert_eq!(kept.active_library, Some(a.clone()), "the kept folder is now the explicit choice");
        assert_eq!(kept.library_roots, vec![a.clone()]);
        assert!(a.join("store").is_dir(), "the library layout is created by the same check as every switch");
        assert_eq!(std::fs::read(a.join("model.bin")).unwrap(), b"bytes");
        assert_eq!(std::fs::read(a.join("store").join(".plinth-write-test")).unwrap(), b"user bytes", "keeping never overwrites or deletes the user's file named like the old probe");

        assert_eq!(clear_library_choice(&app).await.unwrap(), Some(a.clone()));
        let after = app.store.load().unwrap();
        assert_eq!(after.active_library, None, "undo returns to the automatic choice");
        assert_eq!(after.library_roots, vec![a.clone()], "the known folder stays listed");
        assert!(a.is_dir());
        assert_eq!(std::fs::read(a.join("model.bin")).unwrap(), b"bytes");
        assert_eq!(clear_library_choice(&app).await.unwrap(), None, "already automatic: nothing to clear");
    }
}
