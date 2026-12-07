//! Cache cleanup: what could be deleted, how much space that really gives back, and the deletion after a confirm.
//!
//! Two kinds of leftovers:
//! * blobs in the content store that no model references any more (plinth-core's `gc`), and
//! * derived folders (`derived/<engine>/<name>`) that are unfinished (`*.partial`) or carry no readable build stamp.
//!
//! A file that is also hard-linked from somewhere else (an imported model folder, another library) gives no space back
//! when its store link is removed, so only files with a link count of 1 count as reclaimable. Nothing is deleted without
//! `confirm: true`, and nothing while a download, conversion or engine install is running.
//!
//! The disk budget (`.budget.json`) is only given back what it charged: the ledger keeps the paths it charged (the store blob
//! of a download, the folder a conversion wrote), and this module refunds exactly the bytes of those paths that it really
//! deleted. A blob that was in the library before the ledger existed, an untracked store temp file or anything else this
//! ledger never charged frees disk space but refunds nothing. A charged path that is gone without this cleanup deleting it
//! stays counted (the ledger cannot tell what happened to its bytes) and the reply names it in `budget_dead_records` once, so a
//! total that does not go down has a visible reason.

use super::state::App;
use plinth_core::msg::Code;
use plinth_core::cas::GcKind;
use plinth_runtime::budget::{self, Deleted};
use plinth_runtime::{link_count, Library};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc},
};

/// Bytes a deletion of `path` (a file or a folder) would give back: files nobody else links to.
pub fn reclaimable(path: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(p) = stack.pop() {
        let Ok(md) = std::fs::symlink_metadata(&p) else { continue };
        if md.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&p) {
                stack.extend(rd.flatten().map(|e| e.path()));
            }
        } else if link_count(&p) == Some(1) {
            total += md.len();
        }
    }
    total
}

fn kind_name(k: &GcKind) -> &'static str {
    match k {
        GcKind::Unreferenced => "unreferenced",
        GcKind::Untracked => "untracked",
        GcKind::TmpLeftover => "tmp",
    }
}

/// Derived folders that are not usable: unfinished conversions and folders without a readable stamp.
pub fn stale_derived(root: &Path) -> Vec<(PathBuf, &'static str)> {
    let mut out = vec![];
    let Ok(engines) = std::fs::read_dir(root.join("derived")) else { return out };
    for eng in engines.flatten() {
        if !eng.path().is_dir() {
            continue;
        }
        let Ok(items) = std::fs::read_dir(eng.path()) else { continue };
        for it in items.flatten() {
            let p = it.path();
            if !p.is_dir() {
                continue;
            }
            let name = it.file_name().to_string_lossy().to_string();
            if name.ends_with(".partial") {
                out.push((p, "partial"));
            } else {
                let stamp = p.join("build_stamp.json");
                let ok = std::fs::read_to_string(&stamp).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).is_some();
                if !ok {
                    out.push((p, "no_stamp"));
                }
            }
        }
    }
    out
}

/// True while any task (download, prepare, engine install) is still running.
pub fn busy(app: &App) -> bool {
    app.tasks.lock().unwrap().values().any(|c| !c.done.load(Ordering::SeqCst))
}

fn disk_of(root: &Path) -> String {
    root.to_string_lossy().chars().next().map(|c| format!("{}:", c.to_ascii_uppercase())).unwrap_or_default()
}

pub async fn scan(app: &Arc<App>) -> Result<Value, String> {
    let root = app.library_root().await;
    let hw = app.refresh_hardware().await;
    let free = super::hw::free_bytes_for(&hw, &root);
    let is_busy = busy(app);
    tokio::task::spawn_blocking(move || scan_blocking(&root, free, is_busy)).await.map_err(|e| e.to_string())?
}

pub fn scan_blocking(root: &Path, free: Option<u64>, is_busy: bool) -> Result<Value, String> {
    if !root.join("store").exists() && !root.join("derived").exists() {
        return Ok(json!({ "root": root.to_string_lossy(), "disk": disk_of(root), "free_bytes": free, "busy": is_busy, "reclaim_bytes": 0, "blobs": { "count": 0, "reclaim_bytes": 0, "items": [] }, "derived": { "count": 0, "reclaim_bytes": 0, "items": [] } }));
    }
    let lib = Library::open(root).map_err(|e| super::errors::from_runtime(&e).plain())?;
    let mut cas = lib.open_cas().map_err(|e| super::errors::from_runtime(&e).plain())?;
    let rep = cas.gc(false).map_err(|e| super::errors::err(Code::CacheScanFailed, &[("detail", json!(e.to_string()))]))?;
    let mut blobs: Vec<Value> = rep
        .items
        .iter()
        .map(|i| {
            let r = reclaimable(&i.path);
            json!({ "kind": kind_name(&i.kind), "hash": i.hash, "path": i.path.to_string_lossy(), "size": i.size, "reclaim_bytes": r, "shared": r == 0 && i.size > 0 })
        })
        .collect();
    let blob_reclaim: u64 = blobs.iter().map(|b| b["reclaim_bytes"].as_u64().unwrap_or(0)).sum();
    let blob_count = blobs.len();
    blobs.sort_by_key(|b| std::cmp::Reverse(b["reclaim_bytes"].as_u64().unwrap_or(0)));
    blobs.truncate(30);
    let mut ders: Vec<Value> = stale_derived(root)
        .into_iter()
        .map(|(p, why)| {
            let size = super::guard::dir_bytes(&p);
            json!({ "path": p.to_string_lossy(), "reason": why, "size": size, "reclaim_bytes": reclaimable(&p) })
        })
        .collect();
    let der_reclaim: u64 = ders.iter().map(|b| b["reclaim_bytes"].as_u64().unwrap_or(0)).sum();
    let der_count = ders.len();
    ders.truncate(30);
    Ok(json!({
        "root": root.to_string_lossy(), "disk": disk_of(root), "free_bytes": free, "busy": is_busy,
        "reclaim_bytes": blob_reclaim + der_reclaim,
        "blobs": { "count": blob_count, "reclaim_bytes": blob_reclaim, "listed_bytes": rep.bytes, "items": blobs },
        "derived": { "count": der_count, "reclaim_bytes": der_reclaim, "items": ders },
    }))
}

/// Delete what `scan` lists. `confirm` must be true.
pub async fn clean(app: &Arc<App>, confirm: bool) -> Result<Value, String> {
    if !confirm {
        return Err(super::errors::err(Code::CacheNeedsConfirm, &[]));
    }
    if busy(app) {
        return Err(super::errors::err(Code::CacheBusy, &[]));
    }
    if app.instance.lock().unwrap().state == "starting" {
        return Err(super::errors::err(Code::CacheStarting, &[]));
    }
    let root = app.library_root().await;
    let before = scan(app).await?;
    let (r2, ) = (root.clone(),);
    let res = tokio::task::spawn_blocking(move || clean_blocking(&r2)).await.map_err(|e| e.to_string())??;
    let hw = app.refresh_hardware().await;
    let free = super::hw::free_bytes_for(&hw, &root);
    let mut out = res;
    out["before_reclaim_bytes"] = before["reclaim_bytes"].clone();
    out["free_bytes_after"] = json!(free);
    Ok(out)
}

/// Deletes one stale derived folder and reports the bytes the disk really gave back for it. A folder that cannot be deleted is
/// an error and gives nothing back: the caller only refunds what this returned.
fn delete_stale_dir(p: &Path) -> Result<u64, String> {
    let freed = reclaimable(p);
    std::fs::remove_dir_all(p).map(|()| freed).map_err(|e| format!("{}: {e}", p.display()))
}

/// The library's disk budget as the cleanup sees it (the limit only matters to steps, not to a refund).
fn disk_budget(root: &Path) -> budget::Budget {
    budget::Budget::new(root, budget::limit_from_env().ok().flatten().unwrap_or(0))
}

/// Give the disk budget back the bytes it charged for paths that are now really gone. Only what the ledger recorded for those
/// paths is refunded (see `Budget::give_back_deleted`), and only for a path that was deleted successfully: the caller passes
/// what it removed. Returns what was really taken out of the ledger, which can be less than `freed_bytes` or nothing at all.
pub(crate) fn give_back(root: &Path, deleted: &[Deleted]) -> Result<budget::Refund, String> {
    if deleted.is_empty() {
        return Ok(budget::Refund::default());
    }
    disk_budget(root)
        .give_back_deleted(deleted, "cache cleanup: unreferenced store blobs and unfinished derived folders")
        .map_err(|e| super::errors::from_runtime(&plinth_runtime::Error::Budget(e)).plain())
}

pub fn clean_blocking(root: &Path) -> Result<Value, String> {
    let lib = Library::open(root).map_err(|e| super::errors::from_runtime(&e).plain())?;
    let _lock = lib.lock_store();
    let mut cas = lib.open_cas().map_err(|e| super::errors::from_runtime(&e).plain())?;
    let preview = cas.gc(false).map_err(|e| super::errors::err(Code::CacheScanFailed, &[("detail", json!(e.to_string()))]))?;
    // What the disk will really give back for each store leftover, measured before anything is deleted: a blob another hardlink
    // still holds gives 0. These are the only paths this cleanup may ask the disk budget to refund.
    let mut deleted: Vec<Deleted> = preview.items.iter().map(|i| Deleted { path: i.path.clone(), freed: reclaimable(&i.path) }).collect();
    let blob_reclaim: u64 = deleted.iter().map(|d| d.freed).sum();
    // A store deletion that fails ends the cleanup here: nothing is refunded for a path that is still there.
    let rep = cas.gc(true).map_err(|e| super::errors::err(Code::CacheCleanFailed, &[("detail", json!(e.to_string()))]))?;
    let (mut der_removed, mut der_reclaim, mut failed) = (0usize, 0u64, vec![]);
    for (p, _) in stale_derived(root) {
        match delete_stale_dir(&p) {
            Ok(freed) => {
                der_removed += 1;
                der_reclaim += freed;
                deleted.push(Deleted { path: p, freed });
            }
            Err(why) => failed.push(why),
        }
    }
    // The bytes of the paths above that this ledger charged come out of the disk budget; the rest only freed disk space.
    let freed = blob_reclaim + der_reclaim;
    let refund = give_back(root, &deleted)?;
    // Charged paths that are not on disk any more without this cleanup deleting them: their bytes stay counted (the ledger cannot
    // tell what happened to them), so the reply names them once instead of silently keeping a total that never goes down.
    let dead = disk_budget(root).dead_records().map_err(|e| super::errors::from_runtime(&plinth_runtime::Error::Budget(e)).plain())?;
    Ok(json!({
        "blobs_removed": rep.items.len(),
        "blob_reclaim_bytes": blob_reclaim,
        "derived_removed": der_removed,
        "derived_reclaim_bytes": der_reclaim,
        "freed_bytes": freed,
        "budget_given_back_bytes": refund.bytes,
        "budget_given_back_paths": refund.paths,
        "budget_dead_records": {
            "count": dead.count,
            "bytes": dead.bytes,
            "paths": dead.paths.iter().take(20).collect::<Vec<_>>(),
        },
        "failed": failed,
        "deleted": rep.deleted,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use plinth_runtime::budget::Budget;

    #[test]
    fn stale_derived_finds_partial_and_unstamped_but_not_stamped() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("derived").join("strata");
        std::fs::create_dir_all(d.join("gguf-aaaa")).unwrap();
        std::fs::write(d.join("gguf-aaaa").join("build_stamp.json"), "{}").unwrap();
        std::fs::create_dir_all(d.join("gguf-bbbb.partial")).unwrap();
        std::fs::write(d.join("gguf-bbbb.partial").join("x.bin"), vec![0u8; 100]).unwrap();
        std::fs::create_dir_all(d.join("gguf-cccc")).unwrap();
        let mut got: Vec<_> = stale_derived(t.path()).into_iter().map(|(p, w)| (p.file_name().unwrap().to_string_lossy().to_string(), w)).collect();
        got.sort();
        assert_eq!(got, vec![("gguf-bbbb.partial".to_string(), "partial"), ("gguf-cccc".to_string(), "no_stamp")]);
    }

    /// A library whose store holds one blob of `bytes`, imported from a temporary file that is then removed (so the blob is the
    /// only hardlink and its deletion really gives the space back). The blob has no manifest, so the GC lists it as unreferenced.
    fn lib_with_blob(root: &Path, bytes: &[u8]) -> PathBuf {
        let lib = Library::open(root).unwrap();
        let src = root.join(format!("source-{}.bin", bytes.len()));
        std::fs::write(&src, bytes).unwrap();
        let mut cas = lib.open_cas().unwrap();
        let o = cas.import(&src, &plinth_core::cas::ImportOptions::default()).unwrap();
        std::fs::remove_file(&src).unwrap();
        o.blob
    }

    /// A conversion Plinth runs itself: one native step that writes an `a.bin` of `bytes` into the work folder and reports it, so
    /// the disk budget charges it (no program, no engine, no model).
    fn write_job(bytes: usize) -> plinth_engines::convert::Job {
        use plinth_engines::convert::{Accept, Job, NativeStep, Step};
        let step = Step {
            name: "write",
            label: "write the pack".into(),
            program: PathBuf::new(),
            args: vec![],
            env: vec![],
            est_bytes: bytes as u64,
            outputs: vec!["a.bin"],
            accept: Accept::ExitZero,
            script: None,
            native: Some(NativeStep::new(move |ctx| {
                std::fs::write(ctx.work.join("a.bin"), vec![7u8; bytes]).expect("write a.bin");
                ctx.wrote(bytes as u64)?;
                Ok("wrote a.bin".into())
            })),
        };
        Job {
            engine: plinth_engines::types::EngineId::Strata,
            kind: "gguf",
            inputs: plinth_core::fingerprint::Inputs {
                engine_id: "strata".into(),
                engine_version: "t 1".into(),
                format_version: 1,
                prep_flags: vec!["x".into()],
                sources: vec![plinth_core::fingerprint::SourceInput::new("weights:a", "ab".repeat(32))],
            },
            steps: vec![step],
            required: vec!["a.bin"],
            sources: vec![],
            write_exact: false,
            verify: None,
        }
    }

    /// The review's follow-up: a finished conversion's charge follows the stamp step's rename, so the cache page can delete the
    /// finished folder (its stamp gone) and give its bytes back exactly once; a second cleanup gives nothing more.
    #[test]
    fn a_finished_conversion_is_refunded_once_when_the_cleanup_deletes_it() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        // the cache page's library and the engines' own view of the same folder
        Library::open(root).unwrap();
        let budget = Budget::new(root, 1_000_000);
        let job = write_job(1000);
        let dir = plinth_engines::convert::run_with_budget(&plinth_engines::Library::new(root), &job, &plinth_engines::adapter::NoProgress, Some(&budget)).unwrap();
        assert!(dir.is_dir() && dir.join("a.bin").is_file(), "the conversion finished into {}", dir.display());
        let used = budget.used().unwrap();
        assert_eq!(used, 1000, "the step's bytes are charged");
        assert_eq!(budget.dead_records().unwrap().count, 0, "the charge moved with the folder: {:?}", budget.charged_paths().unwrap());
        assert_eq!(budget.charged_paths().unwrap().iter().map(|(_, n)| *n).sum::<u64>(), used, "the whole charge is on the finished folder");
        // a finished folder whose stamp is gone is what the cache page lists as unrecorded
        std::fs::remove_file(dir.join(plinth_core::fingerprint::STAMP_FILE)).unwrap();
        let out = clean_blocking(root).unwrap();
        assert_eq!(out["derived_removed"], json!(1), "{out}");
        assert_eq!(out["budget_given_back_bytes"], json!(1000), "{out}");
        assert_eq!(out["budget_dead_records"]["count"], json!(0), "{out}");
        assert_eq!(budget.used().unwrap(), 0);
        // and a second cleanup has nothing left to refund
        let again = clean_blocking(root).unwrap();
        assert_eq!((again["freed_bytes"].clone(), again["budget_given_back_bytes"].clone()), (json!(0), json!(0)));
        assert_eq!(budget.used().unwrap(), 0);
    }

    /// A charged path that is gone without a cleanup removing it stays counted (the ledger cannot tell what happened to its
    /// bytes) and the reply names it once, rather than silently keeping a total that never goes down.
    #[test]
    fn a_charged_path_that_vanished_is_reported_and_never_refunded() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        Library::open(root).unwrap();
        let gone = root.join("derived/strata/gguf-old.partial");
        std::fs::create_dir_all(&gone).unwrap();
        std::fs::write(gone.join("a.bin"), vec![1u8; 400]).unwrap();
        {
            let b = Budget::new(root, 10_000);
            let m = b.begin("an old conversion", 400).unwrap();
            m.wrote(400).unwrap();
            m.charge_path(&gone, 400).unwrap();
        }
        // removed without Plinth (Explorer), so the cleanup has nothing to delete and nothing to refund
        std::fs::remove_dir_all(&gone).unwrap();
        let out = clean_blocking(root).unwrap();
        assert_eq!(out["budget_given_back_bytes"], json!(0), "{out}");
        assert_eq!(out["budget_dead_records"]["count"], json!(1), "{out}");
        assert_eq!(out["budget_dead_records"]["bytes"], json!(400), "{out}");
        assert_eq!(out["budget_dead_records"]["paths"], json!(["derived/strata/gguf-old.partial"]));
        assert_eq!(Budget::new(root, 10_000).used().unwrap(), 400, "the bytes stay counted");
        // the note is per reply; nothing is cleared and nothing is refunded on a later cleanup either
        let again = clean_blocking(root).unwrap();
        assert_eq!((again["budget_given_back_bytes"].clone(), again["budget_dead_records"]["count"].clone()), (json!(0), json!(1)));
        assert_eq!(Budget::new(root, 10_000).used().unwrap(), 400);
    }

    /// P1-2 of the eighth review: a cleanup gives back only the bytes this ledger charged for paths it really deleted. A blob that
    /// was in the library before the ledger existed and an untracked store temp file free space but refund nothing.
    #[test]
    fn a_cleanup_refunds_only_what_the_ledger_charged() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let charged = lib_with_blob(root, &[7u8; 1000]);
        let uncharged = lib_with_blob(root, &[8u8; 500]);
        // a blob file the index never knew about (an interrupted import): the GC removes it as untracked
        let untracked = root.join("store/sha256/fe").join("fe".repeat(32));
        std::fs::create_dir_all(untracked.parent().unwrap()).unwrap();
        std::fs::write(&untracked, vec![5u8; 200]).unwrap();
        let leftover = root.join("store/tmp/leftover");
        std::fs::write(&leftover, vec![9u8; 50]).unwrap();
        {
            let b = Budget::new(root, 10_000);
            let m = b.begin("a model", 1000).unwrap();
            m.wrote(1000).unwrap();
            m.charge_path(&charged, 1000).unwrap();
        }
        assert_eq!(Budget::new(root, 10_000).used().unwrap(), 1000);
        let out = clean_blocking(root).unwrap();
        assert!(out["failed"].as_array().unwrap().is_empty(), "{out}");
        assert_eq!(out["freed_bytes"], json!(1750), "the disk really gave all of it back: {out}");
        assert_eq!(out["budget_given_back_bytes"], json!(1000), "only the charged blob is refunded: {out}");
        let paths = out["budget_given_back_paths"].as_array().unwrap();
        assert_eq!(paths.len(), 1, "{out}");
        let recorded = paths[0].as_str().unwrap();
        let name = charged.file_name().unwrap().to_string_lossy().to_lowercase();
        assert!(recorded.starts_with("store/sha256/") && recorded.ends_with(&name), "the ledger names the blob it refunded: {recorded}");
        assert_eq!(Budget::new(root, 10_000).used().unwrap(), 0);
        assert!(!charged.exists() && !uncharged.exists() && !untracked.exists() && !leftover.exists());
        // a second cleanup has nothing left to delete and nothing left to refund
        let again = clean_blocking(root).unwrap();
        assert_eq!((again["freed_bytes"].clone(), again["budget_given_back_bytes"].clone()), (json!(0), json!(0)));
        assert_eq!(Budget::new(root, 10_000).used().unwrap(), 0);
    }

    /// A charged conversion folder that the cleanup deletes is refunded once, and only after the folder is really gone.
    #[test]
    fn a_charged_derived_folder_is_refunded_once_when_it_is_really_deleted() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        Library::open(root).unwrap();
        let folder = root.join("derived/strata/gguf-aaaa.partial");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("x.bin"), vec![1u8; 700]).unwrap();
        {
            let b = Budget::new(root, 10_000);
            let m = b.begin("a conversion", 700).unwrap();
            m.wrote(700).unwrap();
            m.charge_path(&folder, 700).unwrap();
        }
        let out = clean_blocking(root).unwrap();
        assert_eq!(out["derived_reclaim_bytes"], json!(700), "{out}");
        assert_eq!(out["freed_bytes"], json!(700), "{out}");
        assert_eq!(out["budget_given_back_bytes"], json!(700), "{out}");
        assert_eq!(Budget::new(root, 10_000).used().unwrap(), 0);
        let again = clean_blocking(root).unwrap();
        assert_eq!((again["freed_bytes"].clone(), again["budget_given_back_bytes"].clone()), (json!(0), json!(0)));
    }

    /// The regression the review asks for: a delete that fails gives nothing back, because the caller only passes the paths the
    /// helper really deleted. `remove_dir_all` on a path that is not a folder is the cheapest real failure.
    #[test]
    fn a_delete_that_fails_gives_nothing_back() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let not_a_dir = root.join("derived/strata/not-a-folder.partial");
        std::fs::create_dir_all(not_a_dir.parent().unwrap()).unwrap();
        std::fs::write(&not_a_dir, vec![2u8; 300]).unwrap();
        let e = delete_stale_dir(&not_a_dir).expect_err("a regular file cannot be removed as a folder");
        assert!(e.contains("not-a-folder.partial"), "{e}");
        assert!(not_a_dir.exists(), "a failed delete leaves the path where it was");
        // the budget was charged for it (bad luck), yet the failed delete contributes no entry to refund
        let b = Budget::new(root, 10_000);
        {
            let m = b.begin("a conversion", 300).unwrap();
            m.wrote(300).unwrap();
            m.charge_path(&not_a_dir, 300).unwrap();
        }
        let refund = give_back(root, &[]).unwrap();
        assert_eq!(refund.bytes, 0);
        assert_eq!(b.used().unwrap(), 300, "the charge stays counted: nothing was deleted");
        // a cleanup of the same library passes no entry for a folder it did not remove (the file is not even a stale folder), so
        // nothing is refunded and the file is still there
        let out = clean_blocking(root).unwrap();
        assert_eq!(out["freed_bytes"], json!(0), "{out}");
        assert_eq!(out["budget_given_back_bytes"], json!(0), "{out}");
        assert!(not_a_dir.exists());
        assert_eq!(b.used().unwrap(), 300);
    }

    /// A cleanup of a library with no ledger (no `PLINTH_MAX_NEW_BYTES` run yet) frees space and refunds nothing: it must not
    /// create a ledger either.
    #[test]
    fn a_cleanup_without_a_ledger_frees_space_and_writes_no_ledger() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let blob = lib_with_blob(root, &[3u8; 400]);
        std::fs::write(root.join("store/tmp/x"), vec![4u8; 30]).unwrap();
        let out = clean_blocking(root).unwrap();
        assert_eq!(out["freed_bytes"], json!(430), "{out}");
        assert_eq!(out["budget_given_back_bytes"], json!(0));
        assert!(!blob.exists());
        assert!(!root.join(budget::FILE_NAME).exists(), "no ledger is invented by a cleanup");
    }

    #[test]
    fn shared_files_give_nothing_back() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a.bin");
        std::fs::write(&a, vec![1u8; 1000]).unwrap();
        assert_eq!(reclaimable(&a), 1000);
        std::fs::hard_link(&a, t.path().join("b.bin")).unwrap();
        assert_eq!(reclaimable(&a), 0);
    }
}
