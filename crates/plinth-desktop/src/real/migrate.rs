//! First start after the 0.3.x prototype (Electron): bring over what maps, and keep a copy of what was there.
//!
//! The prototype also lived in `%APPDATA%\Plinth` (`data\config.json`, `data\install-jobs.json`, `data\models`, an Electron
//! profile). The order here is fixed:
//!
//! 1. Detect. The old files are there and `migration-progress.json` does not say everything is done. (Without that file, only
//!    a `migration` record with no error and no model folder pending means an earlier build finished the job. A `backup-0.3`
//!    folder alone does not: that build may have been cut off after the backup. The migration then resumes; the folder is
//!    checked against its manifest and reused, or, when it has none or does not match, left as it is with a new backup next to
//!    it, `backup-0.3-2`.)
//! 2. Back up the small files (`data\*.json`, logs up to a size cap, the receipts) into `<data dir>\backup-0.3.tmp\`, write a
//!    `MANIFEST.json` (size and SHA-256 of every file), check the copy against it, and only then rename the folder to
//!    `backup-0.3\`, before any setting of the new app is written. A required config file (`data\*.json`, `runtime-roots.json`)
//!    that cannot be copied is an error: no backup folder, no change, the error goes into the record, and the next start retries. Model folders, engine downloads, caches and the Electron profile are not copied
//!    (large, rebuildable, and never changed here). The old files are only read; nothing is written to them.
//! 3. Read what maps and write it into the new settings, but only where the user has not set anything yet:
//!    the downloaded models list (folders with weights, added to the library by reference, nothing copied or moved: done by
//!    `import_models` right after start), a library path, the Hugging Face sources (mirror choice), a proxy, the gateway port.
//! 4. Everything else is skipped on purpose (engine paths, per-engine ports, context sizes, GPU layers, overrides, parameters,
//!    caches) and only counted.
//! 5. Leave a record in `desktop-ui.json` (`migration`), which the first tutorial page shows as one line.
//!
//! Progress is kept apart in `<data dir>\migration-progress.json`: the backup, the settings and every model folder each have a
//! state (pending, done, failed), an attempt count and the last error. A part that is done is not repeated; a failed one is
//! retried at the next start (a model folder at most three times). The model import records each folder on its own, so one
//! failure does not clear the others from the list.
//!
//! 0.3.1 itself stores few of these: no proxy, no library path, no gateway port. Its engine ports belong to the engines and are
//! not the gateway port. The source choice of its install jobs (`options.source`) is the one mirror setting it has. Keys
//! such as `proxy` or `libraryRoot` are read where an object-shaped config has them.

use super::appdata;
use plinth_runtime::{Settings, SettingsStore};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

pub const BACKUP_DIR: &str = "backup-0.3";
/// The backup is made here first and renamed to `BACKUP_DIR` when it is whole and checked.
pub const BACKUP_TMP: &str = "backup-0.3.tmp";
/// Size and SHA-256 of every file of the backup.
pub const MANIFEST: &str = "MANIFEST.json";
/// What has been done and what failed, so a start can retry just the failed parts.
pub const PROGRESS_FILE: &str = "migration-progress.json";
/// A model folder that could not be added is tried again at the next start, this many times in all.
const MAX_ATTEMPTS: u32 = 3;
/// Files above this size are not copied into the backup (a service log can be large); they are listed instead.
const MAX_BACKUP_FILE: u64 = 8 * 1024 * 1024;
/// Folders of the old data directory that are never copied: big, rebuildable, and not touched by the new app.
const SKIP_DIRS: &[&str] = &["models", "managed", "derived", "downloads", "engines", "runs", "node_modules"];

/// What the old files say, before anything is applied.
#[derive(Debug, Default, PartialEq)]
pub struct Found {
    /// Folders with model weights: (folder, files, bytes).
    pub models: Vec<(PathBuf, usize, u64)>,
    pub library_root: Option<PathBuf>,
    pub endpoints: Option<Vec<String>>,
    pub proxy: Option<String>,
    pub port: Option<u16>,
    /// What was read and deliberately left out, as short plain names.
    pub skipped: Vec<String>,
}

fn read_json(p: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(p).ok()?).ok()
}

fn str_of<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| v.get(*k).and_then(|x| x.as_str())).map(str::trim).filter(|s| !s.is_empty())
}

const HF_OFFICIAL: &str = "https://huggingface.co";
const HF_MIRROR: &str = "https://hf-mirror.com";

/// Read the old files. Pure with respect to the new app: nothing is written.
pub fn read_legacy(dir: &Path) -> Found {
    let mut f = Found { models: appdata::scan(dir), ..Default::default() };
    let data = dir.join("data");
    if let Some(cfg) = read_json(&data.join("config.json")) {
        // 0.3.x: an array of model setups. They carry engine settings only.
        if let Some(arr) = cfg.as_array() {
            if !arr.is_empty() {
                f.skipped.push(format!("{} model setups (engine, engine port, context, GPU layers, overrides)", arr.len()));
            }
        }
        // An object-shaped config (or a `settings` object inside it) may carry app-level settings.
        let obj = if cfg.get("settings").map(|s| s.is_object()).unwrap_or(false) { cfg["settings"].clone() } else { cfg.clone() };
        if obj.is_object() {
            f.library_root = str_of(&obj, &["libraryRoot", "library_root", "libraryPath", "modelsRoot", "modelRoot"]).map(PathBuf::from).filter(|p| p.is_dir());
            f.proxy = str_of(&obj, &["proxy", "httpProxy", "https_proxy"]).map(|s| s.to_string());
            f.port = obj.get("gatewayPort").or_else(|| obj.get("gateway_port")).or_else(|| obj.get("apiPort")).and_then(|v| v.as_u64()).filter(|p| (1024..=65535).contains(p)).map(|p| p as u16);
            let list = obj.get("endpoints").or_else(|| obj.get("mirrors"));
            if let Some(a) = list.and_then(|v| v.as_array()) {
                let eps: Vec<String> = a.iter().filter_map(|x| x.as_str()).map(|s| s.trim().trim_end_matches('/').to_string()).filter(|s| s.starts_with("https://")).collect();
                if !eps.is_empty() {
                    f.endpoints = Some(eps);
                }
            }
        }
    }
    // The install jobs hold the one source choice 0.3.x has: auto, mirror first, or official only.
    if let Some(jobs) = read_json(&data.join("install-jobs.json")).and_then(|v| v.as_array().cloned()) {
        if f.endpoints.is_none() {
            let last = jobs.iter().rev().find_map(|j| j["options"]["source"].as_str().map(|s| s.to_string()));
            match last.as_deref() {
                Some("official") => f.endpoints = Some(vec![HF_OFFICIAL.into()]),
                Some("mirror") => f.endpoints = Some(vec![HF_MIRROR.into(), HF_OFFICIAL.into()]),
                _ => {}
            }
        }
        if !jobs.is_empty() {
            f.skipped.push(format!("{} install jobs", jobs.len()));
        }
    }
    if dir.join("components").is_dir() {
        f.skipped.push("engine components (the new app installs its own)".into());
    }
    f
}

/// A file whose loss would make the backup useless: the config and state files of the earlier Plinth (`data\*.json` and
/// `runtime-roots.json`). Failing to copy one is an error, not a note in the list of what was left out.
fn is_required(rel: &str) -> bool {
    let r = rel.replace('\\', "/").to_ascii_lowercase();
    r == "runtime-roots.json" || (r.starts_with("data/") && r.matches('/').count() == 1 && r.ends_with(".json"))
}

fn sha256_file(p: &Path) -> std::io::Result<(u64, String)> {
    let mut f = fs::File::open(p)?;
    let (mut h, mut buf, mut n) = (Sha256::new(), vec![0u8; 64 * 1024], 0u64);
    loop {
        let r = f.read(&mut buf)?;
        if r == 0 {
            break;
        }
        h.update(&buf[..r]);
        n += r as u64;
    }
    // sha2 0.11 returns an `Array` that is not `LowerHex`; the digest is written out byte by byte so the hex string the
    // copies are compared by is the same one the rest of Plinth uses.
    Ok((n, h.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>()))
}

/// Copy one file and prove the copy: the size and SHA-256 of the copy must equal those of the original.
fn copy_checked(src: &Path, dst: &Path) -> Result<(u64, String), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::copy(src, dst).map_err(|e| e.to_string())?;
    let copy = sha256_file(dst).map_err(|e| e.to_string())?;
    let orig = sha256_file(src).map_err(|e| e.to_string())?;
    if copy != orig {
        return Err("the copy differs from the original".into());
    }
    Ok(copy)
}

#[derive(Default)]
struct Copied {
    /// (path relative to the old folder, bytes, sha256)
    files: Vec<(String, u64, String)>,
    left_out: Vec<String>,
    required_failed: Vec<String>,
}

fn copy_tree(src: &Path, dst: &Path, depth: usize, out: &mut Copied, root: &Path) {
    if depth > 6 {
        return;
    }
    let rel_of = |p: &Path| p.strip_prefix(root).unwrap_or(p).to_string_lossy().to_string();
    let rd = match fs::read_dir(src) {
        Ok(rd) => rd,
        Err(e) if depth == 0 => return out.required_failed.push(format!("{} (cannot be read: {e})", rel_of(src))),
        Err(e) => return out.left_out.push(format!("{}\\ (folder cannot be read: {e})", rel_of(src))),
    };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        let rel = rel_of(&p);
        let Ok(ty) = e.file_type() else { continue };
        if ty.is_dir() {
            if SKIP_DIRS.iter().any(|s| name.eq_ignore_ascii_case(s)) || name.eq_ignore_ascii_case(BACKUP_DIR) || name.eq_ignore_ascii_case(BACKUP_TMP) {
                out.left_out.push(format!("{rel}\\ (folder, not copied)"));
                continue;
            }
            copy_tree(&p, &dst.join(&name), depth + 1, out, root);
        } else if ty.is_file() {
            let size = e.metadata().map(|m| m.len()).unwrap_or(0);
            if size > MAX_BACKUP_FILE {
                if is_required(&rel) {
                    out.required_failed.push(format!("{rel} ({size} bytes, over the size cap)"));
                } else {
                    out.left_out.push(format!("{rel} ({size} bytes, over the size cap)"));
                }
                continue;
            }
            match copy_checked(&p, &dst.join(&name)) {
                Ok((n, h)) => out.files.push((rel, n, h)),
                Err(e) if is_required(&rel) => out.required_failed.push(format!("{rel}: {e}")),
                Err(e) => out.left_out.push(format!("{rel} (copy failed: {e})")),
            }
        }
    }
}

fn list_files(dir: &Path, base: &Path, out: &mut Vec<String>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        match e.file_type() {
            Ok(t) if t.is_dir() => list_files(&p, base, out),
            Ok(_) => out.push(p.strip_prefix(base).unwrap_or(&p).to_string_lossy().replace('\\', "/")),
            Err(_) => {}
        }
    }
}

/// Check a backup folder against its `MANIFEST.json`: every listed file is there with the listed size and SHA-256, and nothing
/// unlisted is in the folder. Returns the number of files checked.
pub fn verify_manifest(dir: &Path) -> Result<usize, String> {
    let m = read_json(&dir.join(MANIFEST)).ok_or_else(|| format!("{MANIFEST} is missing or unreadable"))?;
    let files = m["files"].as_array().ok_or_else(|| format!("{MANIFEST} has no file list"))?;
    let mut listed = std::collections::BTreeSet::new();
    for f in files {
        let (path, bytes, sha) = (f["path"].as_str().unwrap_or_default(), f["bytes"].as_u64(), f["sha256"].as_str().unwrap_or_default());
        let (n, h) = sha256_file(&dir.join(path)).map_err(|e| format!("{path}: {e}"))?;
        if Some(n) != bytes || h != sha {
            return Err(format!("{path} does not match the manifest"));
        }
        listed.insert(path.to_string());
    }
    let mut found = vec![];
    list_files(dir, dir, &mut found);
    if let Some(extra) = found.iter().find(|f| f.as_str() != MANIFEST && !listed.contains(*f)) {
        return Err(format!("{extra} is not in the manifest"));
    }
    Ok(files.len())
}

/// The old files are copied into `backup-0.3.tmp`, checked against a manifest there, and only then renamed to `backup-0.3`.
/// A backup under the final name is therefore always whole. A required config file that cannot be copied is an error and
/// leaves no backup folder at all. Reads `dir`, writes only inside `dest_root`.
fn build_backup(dir: &Path, tmp: &Path) -> Result<(Vec<String>, Vec<String>), String> {
    let mut c = Copied::default();
    let data = dir.join("data");
    if data.is_dir() {
        copy_tree(&data, &tmp.join("data"), 0, &mut c, dir);
    }
    // The receipt and the small Electron files that say what the old install was.
    for f in ["runtime-roots.json", "Preferences", "Local State"] {
        let p = dir.join(f);
        if !p.is_file() {
            continue;
        }
        match copy_checked(&p, &tmp.join(f)) {
            Ok((n, h)) => c.files.push((f.to_string(), n, h)),
            Err(e) if is_required(f) => c.required_failed.push(format!("{f}: {e}")),
            Err(e) => c.left_out.push(format!("{f} (copy failed: {e})")),
        }
    }
    if !c.required_failed.is_empty() {
        return Err(format!("A required file of the earlier Plinth could not be backed up, so nothing was changed: {}", c.required_failed.join("; ")));
    }
    c.files.sort();
    let names: Vec<String> = c.files.iter().map(|f| f.0.clone()).collect();
    let info = json!({
        "what": "A copy of the small files of the earlier Plinth (0.3.x), made by Plinth 0.1.0 before it changed anything.",
        "source": dir.to_string_lossy(), "files": names, "not_copied": c.left_out,
        "note": "Model folders, engine components and the Electron cache are not copied; they were not changed either.",
        "integrity": format!("{MANIFEST} lists the size and SHA-256 of every file in this folder."),
    });
    let info_bytes = serde_json::to_vec_pretty(&info).unwrap_or_default();
    fs::write(tmp.join("BACKUP-INFO.json"), &info_bytes).map_err(|e| format!("BACKUP-INFO.json: {e}"))?;
    let mut entries: Vec<Value> = c.files.iter().map(|(p, n, h)| json!({ "path": p.replace('\\', "/"), "bytes": n, "sha256": h })).collect();
    let (n, h) = sha256_file(&tmp.join("BACKUP-INFO.json")).map_err(|e| e.to_string())?;
    entries.push(json!({ "path": "BACKUP-INFO.json", "bytes": n, "sha256": h }));
    let manifest = json!({ "version": 1, "algorithm": "sha256", "files": entries });
    fs::write(tmp.join(MANIFEST), serde_json::to_vec_pretty(&manifest).unwrap_or_default()).map_err(|e| format!("{MANIFEST}: {e}"))?;
    verify_manifest(tmp).map_err(|e| format!("the backup did not check out: {e}"))?;
    Ok((names, c.left_out))
}

/// The first name for a new backup next to an existing one that cannot be trusted: `backup-0.3-2`, `backup-0.3-3`, ...
fn next_backup_dir(dest_root: &Path) -> Option<PathBuf> {
    (2..100).map(|n| dest_root.join(format!("{BACKUP_DIR}-{n}"))).find(|p| !p.exists())
}

/// Copy the small old files to `<dest_root>\backup-0.3\`. Returns the backup folder, the copied files and the left-out notes.
/// A `backup-0.3` that already matches its manifest is reused (a start that was cut off after the rename, or an earlier build
/// that never wrote its progress file). One that does not (no manifest, a file that no longer matches) is kept exactly as it is,
/// never overwritten, and a new backup is taken next to it (`backup-0.3-2`), so the earlier Plinth's files are still backed up
/// in a way that can be checked.
pub fn backup(dir: &Path, dest_root: &Path) -> Result<(PathBuf, Vec<String>, Vec<String>), String> {
    let mut dest = dest_root.join(BACKUP_DIR);
    let tmp = dest_root.join(BACKUP_TMP);
    if dest.exists() {
        match verify_manifest(&dest) {
            Ok(_) => {
                let info = read_json(&dest.join("BACKUP-INFO.json")).unwrap_or(Value::Null);
                let list = |k: &str| info[k].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
                return Ok((dest, list("files"), list("not_copied")));
            }
            Err(why) => {
                dest = next_backup_dir(dest_root).ok_or_else(|| format!("{} exists but is not a good backup ({why}), and there is no free name for a new one", dest.display()))?;
            }
        }
    }
    // A temp folder left by a start that was cut off is ours and half-made: start again.
    if tmp.exists() {
        fs::remove_dir_all(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    }
    fs::create_dir_all(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    match build_backup(dir, &tmp) {
        Ok((copied, left_out)) => {
            fs::rename(&tmp, &dest).map_err(|e| format!("the finished backup could not be moved to {}: {e}", dest.display()))?;
            Ok((dest, copied, left_out))
        }
        Err(e) => {
            let _ = fs::remove_dir_all(&tmp);
            Err(e)
        }
    }
}

fn is_default_endpoints(s: &Settings) -> bool {
    s.endpoints == Settings::default().endpoints
}

/// Apply what was found to the settings, only where nothing was set yet. Returns the names of what was applied.
pub fn apply(found: &Found, s: &mut Settings) -> Vec<&'static str> {
    let mut done = vec![];
    if let Some(root) = &found.library_root {
        if s.library_roots.is_empty() && s.active_library.is_none() {
            s.library_roots.push(root.clone());
            s.active_library = Some(root.clone());
            done.push("library");
        }
    }
    if let Some(p) = &found.proxy {
        if s.proxy.is_none() {
            s.proxy = Some(p.clone());
            done.push("proxy");
        }
    }
    if let Some(e) = &found.endpoints {
        if is_default_endpoints(s) && *e != s.endpoints {
            s.endpoints = e.clone();
            done.push("sources");
        }
    }
    if let Some(port) = found.port {
        if s.gateway_port == Settings::default().gateway_port && port != s.gateway_port {
            s.gateway_port = port;
            done.push("port");
        }
    }
    done
}

// ---- Progress -------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    #[default]
    Pending,
    Done,
    Failed,
}

/// One part of the migration (the backup, the settings, one model folder) and how it went.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Part {
    #[serde(default)]
    pub state: State,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub error: Option<String>,
}

impl Part {
    fn ok(&mut self) {
        *self = Part { state: State::Done, attempts: self.attempts + 1, error: None };
    }
    fn fail(&mut self, e: impl ToString) {
        *self = Part { state: State::Failed, attempts: self.attempts + 1, error: Some(e.to_string()) };
    }
    fn is_done(&self) -> bool {
        self.state == State::Done
    }
}

/// What has been done so far, in its own file (`migration-progress.json`), so a failed part is retried at the next start and a
/// finished one is not repeated. It is written before the first change and after every step.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Progress {
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub backup: Part,
    #[serde(default)]
    pub backup_dir: String,
    #[serde(default)]
    pub backup_files: usize,
    #[serde(default)]
    pub settings: Part,
    #[serde(default)]
    pub applied: Vec<String>,
    #[serde(default)]
    pub skipped: Vec<String>,
    /// Per model folder; `Done` means it was added to the library.
    #[serde(default)]
    pub models: BTreeMap<String, Part>,
    /// Only while resuming an earlier build's unfinished migration: the model folders its record still listed as pending.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earlier_pending: Option<Vec<String>>,
    /// The earlier build's record cannot say which model folders were added (it counted failures but emptied its pending list), so
    /// the library is asked: a folder that is already in it, by its recorded source, is done; the others are still to add. Cleared
    /// once the library has been compared (see [`reconcile_with_library`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recover_from_library: bool,
}

impl Progress {
    pub fn load(path: &Path) -> Option<Progress> {
        serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
    }

    /// Written to a temp file and renamed, so a cut-off write cannot leave half a file.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?).map_err(|e| format!("{}: {e}", tmp.display()))?;
        fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Model folders still to add: not done, and not tried `MAX_ATTEMPTS` times already.
    pub fn open_models(&self) -> Vec<String> {
        self.models.iter().filter(|(_, p)| !p.is_done() && p.attempts < MAX_ATTEMPTS).map(|(k, _)| k.clone()).collect()
    }

    /// The record for `desktop-ui.json` (what the first tutorial page shows), built from the progress.
    pub fn record(&self, seen: bool) -> Value {
        let count = |s: State| self.models.values().filter(|p| p.state == s).count();
        let error = [("backup", &self.backup), ("settings", &self.settings)].iter().find(|(_, p)| p.state == State::Failed).map(|(part, p)| json!({ "part": part, "message": p.error.clone().unwrap_or_default() }));
        let has = |n: &str| self.applied.iter().any(|a| a == n);
        let mut rec = json!({
            "from": if self.from.is_empty() { "0.3.x" } else { &self.from }, "backup": self.backup_dir, "backup_files": self.backup_files, "source": self.source,
            "imported": { "models": self.models.len(), "library": has("library"), "proxy": has("proxy"), "sources": has("sources"), "port": has("port") },
            "skipped": self.skipped, "models_pending": self.open_models(), "seen": seen, "error": error,
        });
        if self.models.values().any(|p| p.attempts > 0) {
            rec["models_added"] = json!(count(State::Done));
            rec["models_failed"] = json!(count(State::Failed));
        }
        rec
    }
}

/// Record how one model folder went.
fn note_import(p: &mut Progress, folder: &str, r: Result<(), String>) {
    let part = p.models.entry(folder.to_string()).or_default();
    match r {
        Ok(()) => part.ok(),
        Err(e) => part.fail(e),
    }
}

/// The whole first-start step. Called before the settings are loaded. Returns the `migration` record for `desktop-ui.json`, or
/// None when there is nothing to do (no old data, or every part is done). A part that failed is tried again at the next start;
/// a part that is done is not repeated. The record carries the error when a part failed.
pub fn first_start(data_dir: &Path, legacy: Option<&Path>) -> Option<Value> {
    let legacy = legacy?;
    if !appdata::looks_like_earlier_plinth(legacy) {
        return None;
    }
    let ui = read_json(&data_dir.join("desktop-ui.json"));
    let pfile = data_dir.join(PROGRESS_FILE);
    let mut p = match Progress::load(&pfile) {
        Some(p) => p,
        None => {
            // No progress file: the very first start, or an earlier build (before the progress file). That build finished when it
            // left a completion record: one with no error and no model folder still pending. A backup folder alone proves only
            // that the backup step ran, so it does not end the migration: the rest is resumed, the folder is kept (checked
            // against its manifest and reused, or left as it is with a new backup next to it, see `backup`).
            let rec = ui.as_ref().and_then(|v| v.get("migration")).filter(|r| r.is_object());
            // An empty pending list alone never means success: the first candidate (20fe414) emptied it after trying to add the
            // folders and left the number of failures in `models_failed`. A record that counted a failure is not a completion.
            let failed_models = rec.and_then(|r| r["models_failed"].as_u64()).unwrap_or(0) > 0;
            let completed = rec.is_some_and(|r| !r["error"].is_object() && !failed_models && r["models_pending"].as_array().is_none_or(|a| a.is_empty()));
            if completed {
                return None;
            }
            let mut p = Progress { from: "0.3.x".into(), source: legacy.to_string_lossy().to_string(), ..Default::default() };
            if failed_models {
                // Its pending list cannot be trusted (it was emptied), so no folder counts as added from it. The library says which are:
                // after the start, the folders it already holds by their recorded source are done, and the others are added.
                p.recover_from_library = true;
            } else {
                // A record with a pending list says which model folders that build had not added yet: the others are done.
                p.earlier_pending = rec.and_then(|r| r["models_pending"].as_array()).map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect());
            }
            p
        }
    };
    if p.backup.is_done() && p.settings.is_done() {
        return None;
    }
    let seen = ui.as_ref().and_then(|v| v["migration"]["seen"].as_bool()).unwrap_or(false);
    let _ = p.save(&pfile);
    // 1. the copy, before anything else is written
    if !p.backup.is_done() {
        match backup(legacy, data_dir) {
            Ok((bdir, copied, _)) => {
                p.backup.ok();
                p.backup_dir = bdir.to_string_lossy().to_string();
                p.backup_files = copied.len();
            }
            // No copy, no change: the old data is left alone and the next start tries again.
            Err(e) => {
                p.backup.fail(e);
                let _ = p.save(&pfile);
                return Some(p.record(seen));
            }
        }
        let _ = p.save(&pfile);
    }
    // 2. read, then write the new settings
    let found = read_legacy(legacy);
    p.skipped = found.skipped.clone();
    for m in &found.models {
        let key = m.0.to_string_lossy().to_string();
        let already = p.earlier_pending.as_ref().is_some_and(|pending| !pending.contains(&key));
        let part = p.models.entry(key).or_default();
        if already && part.attempts == 0 {
            // the earlier build had added this folder already
            part.ok();
        }
    }
    p.earlier_pending = None;
    if !p.settings.is_done() {
        let store = SettingsStore::at(data_dir.join("settings.json"));
        let r = (|| -> Result<Vec<&'static str>, String> {
            let mut s = store.load().map_err(|e| format!("settings.json: {e}"))?;
            let applied = apply(&found, &mut s);
            if !applied.is_empty() {
                s.validate().map_err(|e| e.to_string())?;
                store.save(&s).map_err(|e| e.to_string())?;
            }
            Ok(applied)
        })();
        match r {
            Ok(applied) => {
                p.settings.ok();
                p.applied = applied.iter().map(|s| s.to_string()).collect();
            }
            Err(e) => p.settings.fail(e),
        }
    }
    let _ = p.save(&pfile);
    Some(p.record(seen))
}

/// How a path is compared with a recorded source folder: case and slash style do not matter, a trailing slash does not either.
fn same_folder_key(p: &str) -> String {
    p.trim().trim_start_matches(r"\\?\").replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase()
}

/// The folders the library already holds an import of, by the source folder their import sidecar recorded.
/// (`models\<owner>\<name>\<revision>\plinth.import.json`, see `plinth_runtime::library::IMPORT_SIDECAR`.)
pub fn imported_sources(library_root: &Path) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    let dirs = |p: &Path| fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect::<Vec<_>>();
    for owner in dirs(&library_root.join("models")) {
        for name in dirs(&owner) {
            for rev in dirs(&name) {
                let side = fs::read(rev.join(plinth_runtime::library::IMPORT_SIDECAR)).ok().and_then(|b| serde_json::from_slice::<plinth_runtime::library::ImportSidecar>(&b).ok());
                if let Some(s) = side {
                    out.insert(same_folder_key(&s.source_folder.to_string_lossy()));
                }
            }
        }
    }
    out
}

/// A progress that was rebuilt from an earlier build's record (`recover_from_library`) trusts nothing the record said about model
/// folders. Compares the folders still to add with what the library holds: those already in it are done, the others stay open and
/// are added. Returns how many were found in the library.
pub fn reconcile_with_library(p: &mut Progress, in_library: &std::collections::HashSet<String>) -> usize {
    let mut found = 0;
    if p.recover_from_library {
        for (folder, part) in p.models.iter_mut() {
            if !part.is_done() && in_library.contains(&same_folder_key(folder)) {
                part.ok();
                found += 1;
            }
        }
        p.recover_from_library = false;
    }
    found
}

/// After start: add the model folders of the old install to the library, by reference. One folder failing does not stop the
/// others, and each folder's result is recorded on its own: a failed folder stays on the list for the next start (up to
/// `MAX_ATTEMPTS` starts), a finished one is never added twice.
pub async fn import_models(app: &std::sync::Arc<super::state::App>, h: &tauri::AppHandle) {
    let Some(dir) = app.ui_path.parent().map(Path::to_path_buf) else { return };
    let pfile = dir.join(PROGRESS_FILE);
    let mut p = Progress::load(&pfile).unwrap_or_else(|| {
        // A record from a build before the progress file: its pending list is the work.
        let mut p = Progress::default();
        let list = app.ui.lock().unwrap()["migration"]["models_pending"].as_array().cloned().unwrap_or_default();
        for v in list.iter().filter_map(|v| v.as_str()) {
            p.models.entry(v.to_string()).or_default();
        }
        p
    });
    if p.recover_from_library {
        let root = app.library_root().await;
        let held = tokio::task::spawn_blocking(move || imported_sources(&root)).await.unwrap_or_default();
        let found = reconcile_with_library(&mut p, &held);
        app.log(h, "info", "migrate", format!("The record of an earlier build could not say which model folders were added. {found} of them are in the library already; the rest are added now"));
        let _ = p.save(&pfile);
    }
    let pending = p.open_models();
    if pending.is_empty() {
        return;
    }
    let (mut ok, mut failed) = (0u32, 0u32);
    for folder in &pending {
        let r = super::library::import_folder(app, h, folder.clone(), true, vec![], false).await.map(|_| ());
        match &r {
            Ok(()) => ok += 1,
            Err(e) => {
                failed += 1;
                app.log(h, "warn", "migrate", format!("The model folder {folder} of the earlier Plinth was not added: {e}"));
            }
        }
        note_import(&mut p, folder, r);
        if let Err(e) = p.save(&pfile) {
            app.log(h, "warn", "migrate", format!("The migration progress could not be saved: {e}"));
        }
    }
    app.log(h, "info", "migrate", format!("Earlier Plinth: {ok} model folder(s) added to the library by reference, {failed} not added{}", if failed > 0 { " (tried again at the next start)" } else { "" }));
    {
        let mut ui = app.ui.lock().unwrap();
        if ui["migration"].is_object() {
            let rec = p.record(ui["migration"]["seen"].as_bool().unwrap_or(false));
            for k in ["models_pending", "models_added", "models_failed"] {
                ui["migration"][k] = rec[k].clone();
            }
        }
    }
    app.save_ui();
}

/// Not used by the UI text itself (the line is built there from the record), but the record maps to a message for the log.
pub fn log_line(rec: &Value) -> String {
    if let Some(e) = rec["error"].as_object() {
        return format!("Earlier Plinth ({}) found, but the {} step failed: {}. It is tried again at the next start.", rec["from"].as_str().unwrap_or("0.3.x"), e["part"].as_str().unwrap_or("?"), e["message"].as_str().unwrap_or(""));
    }
    let i = &rec["imported"];
    format!(
        "Earlier Plinth ({}) found. Backed up {} files to {}. Brought over: {} model folder(s){}{}{}{}",
        rec["from"].as_str().unwrap_or("0.3.x"),
        rec["backup_files"],
        rec["backup"].as_str().unwrap_or(""),
        i["models"],
        if i["library"] == json!(true) { ", library path" } else { "" },
        if i["sources"] == json!(true) { ", download sources" } else { "" },
        if i["proxy"] == json!(true) { ", proxy" } else { "" },
        if i["port"] == json!(true) { ", port" } else { "" },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn old_install(root: &Path) {
        let data = root.join("data");
        fs::create_dir_all(data.join("models").join("llama")).unwrap();
        fs::write(data.join("models").join("llama").join("m.gguf"), vec![1u8; 100]).unwrap();
        fs::write(data.join("config.json"), r#"[{"id":"a","engine":"llama","modelDir":"x","port":18182,"context":4096}]"#).unwrap();
        fs::write(data.join("install-jobs.json"), r#"[{"id":"j1","options":{"source":"auto"}},{"id":"j2","options":{"source":"official"}}]"#).unwrap();
        fs::write(root.join("runtime-roots.json"), "{}").unwrap();
    }

    #[test]
    fn what_maps_is_read_and_the_rest_is_counted_as_skipped() {
        let t = tempfile::tempdir().unwrap();
        old_install(t.path());
        let f = read_legacy(t.path());
        assert_eq!(f.models.len(), 1);
        assert_eq!(f.endpoints, Some(vec![HF_OFFICIAL.to_string()]), "the last job asked for the official site only");
        assert_eq!(f.port, None, "engine ports are not the gateway port");
        assert!(f.skipped.iter().any(|s| s.contains("model setups")));
    }

    #[test]
    fn an_object_config_can_carry_proxy_port_library_and_sources() {
        let t = tempfile::tempdir().unwrap();
        let lib = t.path().join("lib");
        fs::create_dir_all(&lib).unwrap();
        fs::create_dir_all(t.path().join("data")).unwrap();
        let cfg = json!({ "settings": { "libraryRoot": lib.to_string_lossy(), "proxy": "http://127.0.0.1:7890", "gatewayPort": 18000, "mirrors": ["https://hf-mirror.com/", "http://insecure"] } });
        fs::write(t.path().join("data").join("config.json"), cfg.to_string()).unwrap();
        let f = read_legacy(t.path());
        assert_eq!(f.library_root.as_deref(), Some(lib.as_path()));
        assert_eq!(f.proxy.as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(f.port, Some(18000));
        assert_eq!(f.endpoints, Some(vec!["https://hf-mirror.com".to_string()]), "only https sources are taken");
    }

    #[test]
    fn nothing_the_user_already_set_is_overwritten() {
        let found = Found { proxy: Some("http://a:1".into()), port: Some(18000), endpoints: Some(vec![HF_OFFICIAL.into()]), ..Default::default() };
        let mut s = Settings::default();
        s.proxy = Some("http://mine:2".into());
        s.gateway_port = 17999;
        assert_eq!(apply(&found, &mut s), vec!["sources"]);
        assert_eq!(s.proxy.as_deref(), Some("http://mine:2"));
        assert_eq!(s.gateway_port, 17999);
    }

    #[test]
    fn the_backup_is_made_first_leaves_the_source_alone_and_skips_the_big_folders() {
        let old = tempfile::tempdir().unwrap();
        let new = tempfile::tempdir().unwrap();
        old_install(old.path());
        let before = fs::read(old.path().join("data").join("config.json")).unwrap();
        let rec = first_start(new.path(), Some(old.path())).expect("migration ran");
        let b = new.path().join(BACKUP_DIR);
        assert_eq!(fs::read(b.join("data").join("config.json")).unwrap(), before);
        assert!(b.join("data").join("install-jobs.json").is_file() && b.join("runtime-roots.json").is_file() && b.join("BACKUP-INFO.json").is_file());
        assert!(!b.join("data").join("models").exists(), "model folders are not copied");
        assert_eq!(fs::read(old.path().join("data").join("config.json")).unwrap(), before, "the old files are untouched");
        assert!(old.path().join("data").join("models").join("llama").join("m.gguf").is_file());
        assert_eq!(rec["imported"]["models"], json!(1));
        assert_eq!(rec["imported"]["sources"], json!(true));
        let s = SettingsStore::at(new.path().join("settings.json")).load().unwrap();
        assert_eq!(s.endpoints, vec![HF_OFFICIAL.to_string()]);
        // a second start does nothing
        assert!(first_start(new.path(), Some(old.path())).is_none());
    }

    #[test]
    fn the_backup_is_built_in_a_temp_folder_checked_against_a_manifest_and_renamed_into_place() {
        let old = tempfile::tempdir().unwrap();
        let new = tempfile::tempdir().unwrap();
        old_install(old.path());
        // a temp folder left by a start that was cut off is not mixed into the new backup
        fs::create_dir_all(new.path().join(BACKUP_TMP)).unwrap();
        fs::write(new.path().join(BACKUP_TMP).join("stale.txt"), "x").unwrap();
        first_start(new.path(), Some(old.path())).expect("migration ran");
        let b = new.path().join(BACKUP_DIR);
        assert!(!new.path().join(BACKUP_TMP).exists(), "the temp folder is gone after the rename");
        assert!(!b.join("stale.txt").exists());
        let m: Value = serde_json::from_str(&fs::read_to_string(b.join(MANIFEST)).unwrap()).unwrap();
        let paths: Vec<&str> = m["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
        assert!(paths.contains(&"data/config.json") && paths.contains(&"data/install-jobs.json") && paths.contains(&"runtime-roots.json"), "{paths:?}");
        assert_eq!(m["files"][0]["sha256"].as_str().unwrap().len(), 64);
        assert_eq!(verify_manifest(&b).unwrap(), paths.len());
        // a changed, an extra and a missing file are each found
        let cfg = b.join("data").join("config.json");
        let good = fs::read(&cfg).unwrap();
        fs::write(&cfg, b"changed").unwrap();
        assert!(verify_manifest(&b).unwrap_err().contains("config.json"));
        fs::write(&cfg, &good).unwrap();
        fs::write(b.join("extra.txt"), "x").unwrap();
        assert!(verify_manifest(&b).unwrap_err().contains("extra.txt"));
        fs::remove_file(b.join("extra.txt")).unwrap();
        fs::remove_file(&cfg).unwrap();
        assert!(verify_manifest(&b).is_err());
    }

    #[test]
    fn a_required_config_file_that_cannot_be_copied_is_an_error_and_leaves_no_backup() {
        let old = tempfile::tempdir().unwrap();
        let new = tempfile::tempdir().unwrap();
        old_install(old.path());
        // over the size cap: a required file is not "left out", it is an error
        fs::write(old.path().join("data").join("config.json"), vec![b'['; (MAX_BACKUP_FILE + 1) as usize]).unwrap();
        let rec = first_start(new.path(), Some(old.path())).expect("the failure is reported");
        assert_eq!(rec["error"]["part"], "backup");
        assert!(rec["error"]["message"].as_str().unwrap().contains("config.json"), "{rec}");
        assert!(!new.path().join(BACKUP_DIR).exists() && !new.path().join(BACKUP_TMP).exists(), "no half backup is left");
        assert!(!new.path().join("settings.json").exists(), "nothing of the new app was changed");
        assert!(log_line(&rec).contains("failed"));
        let p = Progress::load(&new.path().join(PROGRESS_FILE)).unwrap();
        assert_eq!((p.backup.state, p.backup.attempts), (State::Failed, 1));
        // the file is fixed: the next start retries and succeeds
        fs::write(old.path().join("data").join("config.json"), "[]").unwrap();
        let rec = first_start(new.path(), Some(old.path())).unwrap();
        assert!(rec["error"].is_null(), "{rec}");
        assert!(new.path().join(BACKUP_DIR).join(MANIFEST).is_file());
        assert!(first_start(new.path(), Some(old.path())).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn a_config_file_another_program_holds_open_is_an_error_too() {
        use std::os::windows::fs::OpenOptionsExt;
        let old = tempfile::tempdir().unwrap();
        let new = tempfile::tempdir().unwrap();
        old_install(old.path());
        // share mode 0: nobody else may open it, so the copy fails
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(old.path().join("data").join("install-jobs.json")).unwrap();
        let rec = first_start(new.path(), Some(old.path())).unwrap();
        assert_eq!(rec["error"]["part"], "backup", "{rec}");
        assert!(!new.path().join(BACKUP_DIR).exists());
        drop(held);
        assert!(first_start(new.path(), Some(old.path())).unwrap()["error"].is_null());
    }

    #[test]
    fn a_failed_settings_step_is_retried_without_repeating_the_backup() {
        let old = tempfile::tempdir().unwrap();
        let new = tempfile::tempdir().unwrap();
        old_install(old.path());
        fs::write(new.path().join("settings.json"), "{ this is not json").unwrap();
        let rec = first_start(new.path(), Some(old.path())).unwrap();
        assert_eq!(rec["error"]["part"], "settings", "{rec}");
        assert!(rec["error"]["message"].as_str().unwrap().contains("settings.json"));
        let info = new.path().join(BACKUP_DIR).join("BACKUP-INFO.json");
        let made = fs::metadata(&info).unwrap().modified().unwrap();
        assert_eq!(fs::read_to_string(new.path().join("settings.json")).unwrap(), "{ this is not json", "the unreadable file was not overwritten");
        let p = Progress::load(&new.path().join(PROGRESS_FILE)).unwrap();
        assert!(p.backup.is_done() && p.settings.state == State::Failed);
        fs::remove_file(new.path().join("settings.json")).unwrap();
        let rec = first_start(new.path(), Some(old.path())).unwrap();
        assert!(rec["error"].is_null() && rec["imported"]["sources"] == json!(true), "{rec}");
        assert_eq!(fs::metadata(&info).unwrap().modified().unwrap(), made, "the backup was not made again");
        let p = Progress::load(&new.path().join(PROGRESS_FILE)).unwrap();
        assert!(p.backup.attempts == 1 && p.settings.attempts == 2 && p.settings.is_done());
        assert!(first_start(new.path(), Some(old.path())).is_none());
    }

    #[test]
    fn a_backup_that_is_there_is_reused_when_whole_and_never_overwritten_when_not() {
        let old = tempfile::tempdir().unwrap();
        let new = tempfile::tempdir().unwrap();
        old_install(old.path());
        let (_, files, _) = backup(old.path(), new.path()).unwrap();
        let (_, reused, _) = backup(old.path(), new.path()).unwrap();
        assert_eq!(files, reused);
        // a backup that no longer matches its manifest is kept as it is, and a new one is taken next to it
        fs::write(new.path().join(BACKUP_DIR).join("data").join("config.json"), "tampered").unwrap();
        let (beside, files, _) = backup(old.path(), new.path()).unwrap();
        assert_eq!(beside, new.path().join("backup-0.3-2"));
        assert_eq!(files, reused);
        assert!(verify_manifest(&beside).is_ok());
        assert_eq!(fs::read_to_string(new.path().join(BACKUP_DIR).join("data").join("config.json")).unwrap(), "tampered", "never overwritten");
    }

    #[test]
    fn a_backup_folder_alone_is_not_a_finished_migration_it_is_resumed_from_its_manifest() {
        let old = tempfile::tempdir().unwrap();
        let new = tempfile::tempdir().unwrap();
        old_install(old.path());
        // an earlier candidate was cut off after the backup: the folder is there, no progress file, no record
        let (made, files, _) = backup(old.path(), new.path()).unwrap();
        let info = made.join("BACKUP-INFO.json");
        let stamp = fs::metadata(&info).unwrap().modified().unwrap();
        assert!(!new.path().join(PROGRESS_FILE).exists() && !new.path().join("desktop-ui.json").exists());

        let rec = first_start(new.path(), Some(old.path())).expect("the migration is resumed, not skipped");
        assert!(rec["error"].is_null(), "{rec}");
        assert_eq!(rec["imported"]["models"], json!(1));
        assert_eq!(rec["imported"]["sources"], json!(true), "the settings step ran");
        assert_eq!(rec["models_pending"], json!([old.path().join("data").join("models").join("llama").to_string_lossy()]), "{rec}");
        // the folder was verified and reused: same file, no second backup
        assert_eq!(fs::metadata(&info).unwrap().modified().unwrap(), stamp);
        assert!(!new.path().join("backup-0.3-2").exists());
        let p = Progress::load(&new.path().join(PROGRESS_FILE)).expect("a progress record was rebuilt");
        assert!(p.backup.is_done() && p.settings.is_done());
        assert_eq!((p.backup_dir.as_str(), p.backup_files), (made.to_string_lossy().as_ref(), files.len()));
        // and now it is finished: the next start does nothing
        assert!(first_start(new.path(), Some(old.path())).is_none());
    }

    #[test]
    fn a_backup_folder_without_a_manifest_is_kept_and_a_new_backup_is_taken_next_to_it() {
        let old = tempfile::tempdir().unwrap();
        let new = tempfile::tempdir().unwrap();
        old_install(old.path());
        let odd = new.path().join(BACKUP_DIR);
        fs::create_dir_all(odd.join("data")).unwrap();
        fs::write(odd.join("data").join("config.json"), "an earlier candidate's copy, no manifest").unwrap();

        let rec = first_start(new.path(), Some(old.path())).expect("resumed");
        assert!(rec["error"].is_null(), "{rec}");
        assert_eq!(fs::read_to_string(odd.join("data").join("config.json")).unwrap(), "an earlier candidate's copy, no manifest", "kept as it was");
        assert!(!odd.join(MANIFEST).exists(), "and not touched");
        let beside = new.path().join("backup-0.3-2");
        assert_eq!(verify_manifest(&beside).unwrap(), 4, "the new copy checks out against its own manifest");
        assert_eq!(rec["backup"], json!(beside.to_string_lossy()));
        assert!(first_start(new.path(), Some(old.path())).is_none());
    }

    #[test]
    fn only_a_record_without_error_and_without_pending_models_counts_as_completed() {
        let old = tempfile::tempdir().unwrap();
        old_install(old.path());
        let model = old.path().join("data").join("models").join("llama").to_string_lossy().to_string();
        let new_with = |rec: Value| {
            let new = tempfile::tempdir().unwrap();
            backup(old.path(), new.path()).unwrap();
            fs::write(new.path().join("desktop-ui.json"), json!({ "migration": rec }).to_string()).unwrap();
            new
        };
        // finished by an earlier build
        let done = new_with(json!({ "from": "0.3.x", "error": null, "models_pending": [] }));
        assert!(first_start(done.path(), Some(old.path())).is_none());
        // an earlier build that failed a step: resumed
        let failed = new_with(json!({ "from": "0.3.x", "error": { "part": "settings", "message": "x" }, "models_pending": [] }));
        let rec = first_start(failed.path(), Some(old.path())).expect("resumed after a recorded error");
        assert!(rec["error"].is_null(), "{rec}");
        // an earlier build that still had a model folder pending: only that folder is open, the rest counts as added
        let two = old.path().join("data").join("models").join("second");
        fs::create_dir_all(&two).unwrap();
        fs::write(two.join("m.gguf"), vec![1u8; 10]).unwrap();
        let pending = new_with(json!({ "from": "0.3.x", "error": null, "models_pending": [two.to_string_lossy()] }));
        let rec = first_start(pending.path(), Some(old.path())).expect("resumed with a model folder pending");
        assert_eq!(rec["models_pending"], json!([two.to_string_lossy()]), "{rec}");
        let p = Progress::load(&pending.path().join(PROGRESS_FILE)).unwrap();
        assert!(p.models[&model].is_done(), "the folder the record did not list was added by the earlier build");
    }

    #[test]
    fn an_old_record_that_counted_failures_and_emptied_its_pending_list_is_recovered_from_the_library() {
        let old = tempfile::tempdir().unwrap();
        old_install(old.path());
        let first = old.path().join("data").join("models").join("llama");
        let second = old.path().join("data").join("models").join("second");
        fs::create_dir_all(&second).unwrap();
        fs::write(second.join("m.gguf"), vec![1u8; 10]).unwrap();
        // the record of the first candidate (20fe414) after it tried to add two folders: one went in, one failed, and the pending list was emptied
        let new = tempfile::tempdir().unwrap();
        backup(old.path(), new.path()).unwrap();
        let record = json!({
            "from": "0.3.x", "backup": new.path().join(BACKUP_DIR).to_string_lossy(), "backup_files": 4, "source": old.path().to_string_lossy(),
            "imported": { "models": 2, "library": false, "proxy": false, "sources": false, "port": false },
            "skipped": ["1 model setups"], "models_pending": [], "seen": false, "error": null, "models_added": 1, "models_failed": 1
        });
        fs::write(new.path().join("desktop-ui.json"), json!({ "migration": record }).to_string()).unwrap();

        // an empty pending list alone is not a success
        let rec = first_start(new.path(), Some(old.path())).expect("a recorded failure is resumed, not skipped");
        let p = Progress::load(&new.path().join(PROGRESS_FILE)).unwrap();
        assert!(p.recover_from_library && p.earlier_pending.is_none());
        assert_eq!(p.models.len(), 2);
        assert!(p.models.values().all(|m| !m.is_done()), "nothing is taken as added from the emptied list");
        assert_eq!(rec["models_pending"].as_array().map(Vec::len), Some(2), "{rec}");

        // the library holds the first folder (its import sidecar names it as the source), not the second
        let lib = tempfile::tempdir().unwrap();
        let rev = lib.path().join("models").join("local").join("llama").join("imported");
        fs::create_dir_all(&rev).unwrap();
        let sidecar = plinth_runtime::library::ImportSidecar { schema: 1, source_folder: first.clone(), imported_unix: 1, referenced: vec![] };
        fs::write(rev.join(plinth_runtime::library::IMPORT_SIDECAR), serde_json::to_vec(&sidecar).unwrap()).unwrap();
        let held = imported_sources(lib.path());
        assert!(held.contains(&same_folder_key(&first.to_string_lossy().to_ascii_uppercase().replace('\\', "/"))), "case and slashes do not matter: {held:?}");
        let mut p = p;
        assert_eq!(reconcile_with_library(&mut p, &held), 1);
        assert!(!p.recover_from_library);
        assert_eq!(p.open_models(), vec![second.to_string_lossy().to_string()], "only the folder that is not in the library is added");
        assert!(p.models[&first.to_string_lossy().to_string()].is_done());
        // and a second comparison changes nothing
        assert_eq!(reconcile_with_library(&mut p, &held), 0);
    }

    #[test]
    fn every_model_folder_has_its_own_result_and_failed_ones_stay_on_the_list() {
        let mut p = Progress::default();
        for m in ["C:\\m\\a", "C:\\m\\b", "C:\\m\\c"] {
            p.models.insert(m.into(), Part::default());
        }
        note_import(&mut p, "C:\\m\\a", Ok(()));
        note_import(&mut p, "C:\\m\\b", Err("no weights".into()));
        let r = p.record(false);
        assert_eq!((r["models_added"].clone(), r["models_failed"].clone()), (json!(1), json!(1)));
        assert_eq!(r["models_pending"], json!(["C:\\m\\b", "C:\\m\\c"]), "the failed one and the untried one remain, the added one does not");
        assert_eq!(p.models["C:\\m\\b"].error.as_deref(), Some("no weights"));
        // it is tried MAX_ATTEMPTS times, then left to the user
        note_import(&mut p, "C:\\m\\b", Err("still no weights".into()));
        note_import(&mut p, "C:\\m\\b", Err("still no weights".into()));
        assert_eq!(p.open_models(), vec!["C:\\m\\c".to_string()]);
        // a later success clears the error
        note_import(&mut p, "C:\\m\\c", Ok(()));
        assert_eq!(p.models["C:\\m\\c"].error, None);
        assert_eq!(p.record(false)["models_added"], json!(2));
        // the progress survives a restart
        let d = tempfile::tempdir().unwrap();
        p.save(&d.path().join(PROGRESS_FILE)).unwrap();
        let q = Progress::load(&d.path().join(PROGRESS_FILE)).unwrap();
        assert_eq!(q.models, p.models);
        assert!(!d.path().join("migration-progress.json.tmp").exists());
    }

    #[test]
    fn same_folder_for_old_and_new_data_does_not_copy_the_backup_into_itself() {
        let d = tempfile::tempdir().unwrap();
        old_install(d.path());
        assert!(first_start(d.path(), Some(d.path())).is_some());
        assert!(d.path().join(BACKUP_DIR).join("data").join("config.json").is_file());
        assert!(!d.path().join(BACKUP_DIR).join(BACKUP_DIR).exists());
    }

    #[test]
    fn no_old_files_no_migration() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("settings.json"), "{}").unwrap();
        assert!(first_start(d.path(), Some(d.path())).is_none());
        assert!(!d.path().join(BACKUP_DIR).exists());
    }
}
